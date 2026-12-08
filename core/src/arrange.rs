//! The editable arrangement: how the images are put into groups, first by
//! the engine, then by the user (move, merge, split, dissolve, rename,
//! attach loners, the loner rule), with an undo and a redo stack of whole
//! states (IPC.md "Grouping and edits" and "New names").
//!
//! The arrangement knows no vectors: the exemplar, the matches and the
//! cohesion of a group come from an [`Oracle`], the split from a
//! [`Splitter`] and the loner attachment from an [`Attacher`] (the engine's
//! are in [`crate::cluster`]).
//!
//! Files an output wrote are **written** (IPC.md "Writing part of the
//! arrangement"): they leave every list, and the map of written files lives
//! outside the edit snapshots, so an undo or a redo of an edit never brings
//! one back. A restored snapshot is normalised against that map: written
//! files are taken out, files that came back by an undo of an output and are
//! missing from the snapshot go to "matches nothing".

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use crate::FileId;
use crate::model::LonerRule;

/// The id of a group: stable for the life of the arrangement, never
/// reused. Real groups count from 1.
pub type GroupId = u32;
/// The view id of a single (rule "own") is this plus its file id.
pub const SINGLE_ID_BASE: GroupId = 0x4000_0000;
/// The view id of the one "loners" group (rule "together").
pub const LONERS_GROUP_ID: GroupId = 0x7FFF_FFFF;
/// Most undo (and redo) steps kept.
pub const MAX_UNDO: usize = 100;
/// Longest custom group name, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// The exemplar, the matches and the cohesion of a group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Description {
    /// The most typical member.
    pub exemplar: FileId,
    /// Every member with its match in percent, one decimal (exemplar: 100).
    pub matches: Vec<(FileId, f64)>,
    /// The mean match of the other members (a single: 100).
    pub cohesion: f64,
}

/// What the arrangement needs to know about files.
pub trait Oracle {
    /// The description of a set of members.
    fn describe(&self, members: &[FileId]) -> Description;
    /// The path order key of a file (case-insensitive path).
    fn path_key(&self, id: FileId) -> String;
    /// The extension of a file with its dot, as it is (`".JPG"`), or `""`.
    fn ext(&self, id: FileId) -> String;
}

/// Splits the members of a group in two non-empty halves.
pub trait Splitter {
    /// The two halves.
    fn split(&self, members: &[FileId]) -> (Vec<FileId>, Vec<FileId>);
}

/// Chooses a group for loners: returns `(loner, index into groups)`.
pub trait Attacher {
    /// The attachments.
    fn attach(&self, loners: &[FileId], groups: &[&[FileId]]) -> Vec<(FileId, usize)>;
}

/// Where `move_files` puts the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveTarget {
    /// Into that group (a single's view id: a new group with that image; the
    /// loners group's view id: back to "matches nothing").
    Group(GroupId),
    /// Into one new group.
    New,
    /// Back to "matches nothing".
    Loners,
    /// Left out of the output.
    Excluded,
}

/// An edit that cannot be done, with a message fit for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrangeError(pub String);

impl fmt::Display for ArrangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArrangeError {}

fn err<T>(m: &str) -> Result<T, ArrangeError> {
    Err(ArrangeError(m.to_string()))
}

/// `GroupKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    /// 2 or more images that belong together.
    Group,
    /// One image that matches nothing (rule "own").
    Single,
    /// Every image that matches nothing, as one group (rule "together").
    Loners,
}

/// `Member` of the view.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewMember {
    /// The file.
    pub file_id: FileId,
    /// The most typical image of the group (exactly one, listed first).
    pub exemplar: bool,
    /// Similarity to the exemplar, one decimal.
    pub match_pct: f64,
    /// The `n` of the new name.
    pub index: u32,
    /// `<group name>_<n><ext>`.
    pub new_name: String,
}

/// A file that an output wrote, with the name it was written under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The view id of the group it was written from (a real group, a
    /// single's or the loners group's).
    pub group: GroupId,
    /// The name prefix it was written with.
    pub prefix: String,
    /// The `n` of its name.
    pub index: u32,
    /// The subfolder name of its group then.
    pub folder: String,
    /// The output operation.
    pub op: u64,
}

/// `Group` of the view.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewGroup {
    /// Stable id.
    pub id: GroupId,
    /// The kind.
    pub kind: GroupKind,
    /// The prefix of the new names: the number unless the user named it.
    pub name: String,
    /// `group_<n>` or the user's name.
    pub folder_name: String,
    /// The user typed the name.
    pub custom: bool,
    /// Exemplar first, then match descending, then path.
    pub members: Vec<ViewMember>,
    /// Mean match of the members, one decimal.
    pub cohesion: f64,
    /// The user changed its members.
    pub edited: bool,
    /// Written files under this group's name (not in `members`).
    pub written: usize,
}

/// The arrangement as the UI and the output see it.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// Kind "group" first (largest, then tighter, then lowest file id), then
    /// the singles (path order) or the one loners group.
    pub groups: Vec<ViewGroup>,
    /// Files the user left out, by id.
    pub excluded: Vec<FileId>,
    /// Rule "omit": the images that match nothing (path order); else empty.
    pub omitted: Vec<FileId>,
    /// Every image that matches nothing (path order), whatever the rule.
    pub loners: Vec<FileId>,
    /// Files an output of this arrangement wrote, by id: in no other list.
    pub written: Vec<FileId>,
    /// The loner rule.
    pub rule: LonerRule,
    /// Groups were changed by hand since the engine grouped.
    pub edited: bool,
    /// Steps `undo` can take back.
    pub undo_depth: usize,
    /// Steps `redo` can take again.
    pub redo_depth: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct GroupState {
    id: GroupId,
    name: Option<String>,
    edited: bool,
    /// Exemplar first, then match descending, then path.
    members: Vec<FileId>,
    /// Aligned with `members`.
    matches: Vec<f64>,
    cohesion: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct State {
    groups: Vec<GroupState>,
    loners: BTreeSet<FileId>,
    excluded: BTreeSet<FileId>,
    rule: LonerRule,
    edited: bool,
    next_id: GroupId,
}

/// The editable arrangement.
#[derive(Clone, Debug)]
pub struct Arrangement {
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
    all: HashSet<FileId>,
    /// Written files: outside the snapshots, never undone by an edit undo.
    written: BTreeMap<FileId, Written>,
}

/// The number a prefix of the automatic numbering stands for.
fn number_of(prefix: &str) -> Option<u64> {
    if prefix.is_empty() || !prefix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    prefix.parse().ok()
}

/// Orders members (exemplar first, then match descending, then path, then
/// id) and returns them with their matches and the cohesion.
fn described(members: &[FileId], oracle: &dyn Oracle) -> (Vec<FileId>, Vec<f64>, f64) {
    let d = oracle.describe(members);
    let m: HashMap<FileId, f64> = d.matches.iter().copied().collect();
    let mut rest: Vec<(FileId, f64, String)> = members
        .iter()
        .filter(|&&id| id != d.exemplar)
        .map(|&id| (id, m.get(&id).copied().unwrap_or(0.0), oracle.path_key(id)))
        .collect();
    rest.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.2.cmp(&b.2))
            .then(a.0.cmp(&b.0))
    });
    let mut ids = Vec::with_capacity(members.len());
    let mut matches = Vec::with_capacity(members.len());
    if members.contains(&d.exemplar) {
        ids.push(d.exemplar);
        matches.push(100.0);
    }
    for (id, s, _) in rest {
        ids.push(id);
        matches.push(s);
    }
    (ids, matches, d.cohesion)
}

fn build_group(
    id: GroupId,
    name: Option<String>,
    edited: bool,
    members: &[FileId],
    oracle: &dyn Oracle,
) -> GroupState {
    let (members, matches, cohesion) = described(members, oracle);
    GroupState {
        id,
        name,
        edited,
        members,
        matches,
        cohesion,
    }
}

/// Validates a group name: `Ok(None)` returns the group to its number.
pub fn validate_name(raw: &str) -> Result<Option<String>, ArrangeError> {
    let name = raw.trim_matches(|c: char| c == ' ' || c == '.');
    if name.is_empty() {
        return Ok(None);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return err("A group name can have at most 80 characters.");
    }
    if let Some(c) = name.chars().find(|&c| {
        matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
    }) {
        let shown = if c.is_control() {
            "a control character".to_string()
        } else {
            format!("\"{c}\"")
        };
        return Err(ArrangeError(format!(
            "A group name cannot contain {shown}: it is part of a file name."
        )));
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && matches!(upper.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        return Err(ArrangeError(format!(
            "\"{name}\" is a reserved device name in Windows and cannot be used."
        )));
    }
    if name.chars().all(|c| c.is_ascii_digit()) {
        return err(
            "A name of digits only is not possible: numbers belong to the automatic numbering.",
        );
    }
    let lower = name.to_lowercase();
    if let Some(n) = lower.strip_prefix("group_")
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit())
    {
        return err(
            "\"group_<number>\" is the folder name of a numbered group and cannot be used.",
        );
    }
    Ok(Some(name.to_string()))
}

impl Arrangement {
    /// The arrangement of the engine's clusters: every file of `all_files`
    /// not in a cluster of 2 or more is a loner. A file listed twice stays
    /// in its first cluster.
    pub fn from_clusters(
        clusters: Vec<Vec<FileId>>,
        all_files: &[FileId],
        rule: LonerRule,
        oracle: &dyn Oracle,
    ) -> Arrangement {
        let all: HashSet<FileId> = all_files.iter().copied().collect();
        let mut used: HashSet<FileId> = HashSet::new();
        let mut groups = Vec::new();
        let mut next_id = 1;
        for c in clusters {
            let members: Vec<FileId> = c
                .into_iter()
                .filter(|id| all.contains(id) && used.insert(*id))
                .collect();
            if members.len() < 2 {
                for id in members {
                    used.remove(&id);
                }
                continue;
            }
            groups.push(build_group(next_id, None, false, &members, oracle));
            next_id += 1;
        }
        let loners = all
            .iter()
            .copied()
            .filter(|id| !used.contains(id))
            .collect();
        Arrangement {
            state: State {
                groups,
                loners,
                excluded: BTreeSet::new(),
                rule,
                edited: false,
                next_id,
            },
            undo: Vec::new(),
            redo: Vec::new(),
            all,
            written: BTreeMap::new(),
        }
    }

    /// `set_similarity`: the engine's new clusters of the files that are not
    /// written (see [`Self::remaining`]) replace the groups; the written
    /// files keep their names and stay out. Cluster members that are written
    /// by now are dropped, and a file that is not written and in no cluster
    /// is a loner. New group ids continue after every id used so far, so no
    /// new group is taken for the group a written file came from. Clears the
    /// edit history; keeps the loner rule.
    pub fn regroup(&mut self, clusters: Vec<Vec<FileId>>, oracle: &dyn Oracle) {
        let remaining = self.remaining();
        let fresh = Self::from_clusters(clusters, &remaining, self.state.rule, oracle);
        let offset = self.state.next_id - 1;
        let mut state = fresh.state;
        for g in &mut state.groups {
            g.id += offset;
        }
        state.next_id += offset;
        self.state = state;
        self.undo.clear();
        self.redo.clear();
    }

    /// Every file that is not written, ascending.
    pub fn remaining(&self) -> Vec<FileId> {
        let mut v: Vec<FileId> = self
            .all
            .iter()
            .copied()
            .filter(|i| !self.written.contains_key(i))
            .collect();
        v.sort_unstable();
        v
    }

    /// The written files with the names they were written under.
    pub fn written(&self) -> &BTreeMap<FileId, Written> {
        &self.written
    }

    /// Marks files that an output wrote (`ids`: the files it copied, moved
    /// or renamed, and in place the unchanged ones), with the names that
    /// `view`, the view the output was planned from, gave them. Not an edit
    /// step. Ids that are not in a group of `view`, or already written, are
    /// ignored. Returns how many files were marked.
    pub fn mark_written(
        &mut self,
        view: &View,
        ids: &[FileId],
        op: u64,
        oracle: &dyn Oracle,
    ) -> usize {
        let want: HashSet<FileId> = ids
            .iter()
            .copied()
            .filter(|i| self.all.contains(i) && !self.written.contains_key(i))
            .collect();
        let mut marked = 0;
        for g in &view.groups {
            for m in &g.members {
                if want.contains(&m.file_id) && !self.written.contains_key(&m.file_id) {
                    self.written.insert(
                        m.file_id,
                        Written {
                            group: g.id,
                            prefix: g.name.clone(),
                            index: m.index,
                            folder: g.folder_name.clone(),
                            op,
                        },
                    );
                    marked += 1;
                }
            }
        }
        if marked > 0 {
            Self::normalize(&mut self.state, &self.written, &self.all, oracle);
        }
        marked
    }

    /// The undo of output `op` put `ids` back (restored, or the copy
    /// removed): those that `op` wrote are no longer written. Each returns
    /// to the group it was written from when that group still exists, else
    /// to "matches nothing"; its index is free again. Not an edit step.
    /// Returns the files that came back.
    pub fn unwrite(&mut self, ids: &[FileId], op: u64, oracle: &dyn Oracle) -> Vec<FileId> {
        let mut back = Vec::new();
        let mut touched: HashSet<GroupId> = HashSet::new();
        // Hidden groups (all members written) that are shown again: their
        // name may have been given to another group in the meantime.
        let hidden: HashSet<GroupId> = self
            .state
            .groups
            .iter()
            .filter(|g| g.members.is_empty())
            .map(|g| g.id)
            .collect();
        for &id in ids {
            if !self.written.get(&id).is_some_and(|w| w.op == op) {
                continue;
            }
            let Some(w) = self.written.remove(&id) else {
                continue;
            };
            match Self::group_index(&self.state, w.group) {
                Some(gi) => {
                    self.state.groups[gi].members.push(id);
                    touched.insert(w.group);
                }
                None => {
                    self.state.loners.insert(id);
                }
            }
            back.push(id);
        }
        let taken: HashSet<String> = self
            .state
            .groups
            .iter()
            .filter(|g| !hidden.contains(&g.id))
            .filter_map(|g| g.name.as_ref().map(|n| n.to_lowercase()))
            .collect();
        for g in &mut self.state.groups {
            if touched.contains(&g.id) {
                let mut name = g.name.clone();
                if hidden.contains(&g.id)
                    && name
                        .as_ref()
                        .is_some_and(|n| taken.contains(&n.to_lowercase()))
                {
                    name = None;
                }
                *g = build_group(g.id, name, g.edited, &g.members, oracle);
            }
        }
        // A group of one that holds no written file any more follows the
        // usual rule: its image matches nothing.
        let holders: HashSet<GroupId> = self.written.values().map(|w| w.group).collect();
        let mut alone = Vec::new();
        self.state.groups.retain(|g| {
            let keep = g.members.len() >= 2 || holders.contains(&g.id);
            if !keep {
                alone.extend(g.members.iter().copied());
            }
            keep
        });
        self.state.loners.extend(alone);
        back
    }

    /// Takes the written files out of `state` and puts every other file
    /// that is in no list into "matches nothing". A group that lost files
    /// is described again (its edited flag kept). A group that holds
    /// written files stays, also with one image left or with none (then it
    /// is not shown); any other group disappears when empty, and one image
    /// left becomes a loner.
    fn normalize(
        state: &mut State,
        written: &BTreeMap<FileId, Written>,
        all: &HashSet<FileId>,
        oracle: &dyn Oracle,
    ) {
        let holders: HashSet<GroupId> = written.values().map(|w| w.group).collect();
        let mut present: HashSet<FileId> = HashSet::new();
        let mut kept = Vec::with_capacity(state.groups.len());
        let mut to_loners = Vec::new();
        for g in std::mem::take(&mut state.groups) {
            let members: Vec<FileId> = g
                .members
                .iter()
                .copied()
                .filter(|m| !written.contains_key(m))
                .collect();
            present.extend(members.iter().copied());
            // A group of fewer than two that no longer holds written files
            // (an undo of an output since the snapshot) is settled too.
            if members.len() == g.members.len() && (members.len() >= 2 || holders.contains(&g.id)) {
                kept.push(g);
                continue;
            }
            match members.len() {
                // Every member written: the group stays, empty and not
                // shown, so that an undo of the output can bring them back.
                0 if holders.contains(&g.id) => kept.push(GroupState {
                    members: Vec::new(),
                    matches: Vec::new(),
                    ..g
                }),
                0 => {}
                1 if !holders.contains(&g.id) => to_loners.push(members[0]),
                _ => kept.push(build_group(g.id, g.name, g.edited, &members, oracle)),
            }
        }
        state.groups = kept;
        state.loners.extend(to_loners);
        state.loners.retain(|f| !written.contains_key(f));
        state.excluded.retain(|f| !written.contains_key(f));
        present.extend(state.loners.iter().copied());
        present.extend(state.excluded.iter().copied());
        for &f in all {
            if !present.contains(&f) && !written.contains_key(&f) {
                state.loners.insert(f);
            }
        }
    }

    /// The loner rule.
    pub fn loner_rule(&self) -> LonerRule {
        self.state.rule
    }

    /// Groups were changed by hand since the engine grouped.
    pub fn is_edited(&self) -> bool {
        self.state.edited
    }

    /// Steps `undo` can take back.
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Steps `redo` can take again.
    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    /// The members of each real group (kind "group") that is shown, in
    /// state order.
    pub fn group_members(&self) -> Vec<(GroupId, Vec<FileId>)> {
        self.state
            .groups
            .iter()
            .filter(|g| !g.members.is_empty())
            .map(|g| (g.id, g.members.clone()))
            .collect()
    }

    /// Applies a new state as one undo step; a state equal to the current
    /// one is no step at all.
    fn commit(&mut self, new: State) {
        if new == self.state {
            return;
        }
        let old = std::mem::replace(&mut self.state, new);
        self.undo.push(old);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn group_index(state: &State, id: GroupId) -> Option<usize> {
        state.groups.iter().position(|g| g.id == id)
    }

    /// The index of a group that is shown (an empty group, all of whose
    /// members are written, is not, and no edit can name it).
    fn visible_index(state: &State, id: GroupId) -> Option<usize> {
        Self::group_index(state, id).filter(|&i| !state.groups[i].members.is_empty())
    }

    /// Rebuilds the touched groups: an empty one disappears, one with a
    /// single image becomes a loner, the others are described again and
    /// marked edited.
    /// A group that holds written files stays a group with one image, and
    /// stays (not shown) with none.
    fn settle(&self, state: &mut State, touched: &HashSet<GroupId>, oracle: &dyn Oracle) {
        let holders: HashSet<GroupId> = self.written.values().map(|w| w.group).collect();
        let mut kept = Vec::with_capacity(state.groups.len());
        for g in std::mem::take(&mut state.groups) {
            if !touched.contains(&g.id) {
                kept.push(g);
                continue;
            }
            match g.members.len() {
                0 if holders.contains(&g.id) => kept.push(GroupState {
                    matches: Vec::new(),
                    edited: true,
                    ..g
                }),
                0 => {}
                1 if holders.contains(&g.id) => {
                    kept.push(build_group(g.id, g.name, true, &g.members, oracle));
                }
                1 => {
                    state.loners.insert(g.members[0]);
                }
                _ => kept.push(build_group(g.id, g.name, true, &g.members, oracle)),
            }
        }
        state.groups = kept;
    }

    /// `move_files`.
    pub fn move_files(
        &mut self,
        ids: &[FileId],
        target: MoveTarget,
        oracle: &dyn Oracle,
    ) -> Result<(), ArrangeError> {
        let mut seen = HashSet::new();
        let ids: Vec<FileId> = ids.iter().copied().filter(|i| seen.insert(*i)).collect();
        if ids.is_empty() {
            return err("No image is selected.");
        }
        if ids.iter().any(|i| !self.all.contains(i)) {
            return err("An image of this list is not in the analysis.");
        }
        if ids.iter().any(|i| self.written.contains_key(i)) {
            return err("An image of this list is already written.");
        }
        let mut s = self.state.clone();
        // Resolve the view ids of singles and of the loners group.
        let mut extra: Option<FileId> = None;
        let target = match target {
            MoveTarget::Group(LONERS_GROUP_ID) => MoveTarget::Loners,
            MoveTarget::Group(g) if g >= SINGLE_ID_BASE => {
                let f = g - SINGLE_ID_BASE;
                if !s.loners.contains(&f) {
                    return err("That group does not exist any more.");
                }
                extra = Some(f);
                MoveTarget::New
            }
            MoveTarget::Group(g) => {
                if Self::visible_index(&s, g).is_none() {
                    return err("That group does not exist any more.");
                }
                MoveTarget::Group(g)
            }
            t => t,
        };
        let mut new_members: Vec<FileId> = extra.into_iter().collect();
        new_members.extend(ids.iter().copied().filter(|i| Some(*i) != extra));
        if target == MoveTarget::New && new_members.len() < 2 {
            return err("A new group needs at least two images.");
        }
        let mut touched: HashSet<GroupId> = HashSet::new();
        let stay_in = match target {
            MoveTarget::Group(g) => Some(g),
            _ => None,
        };
        for g in &mut s.groups {
            if Some(g.id) == stay_in {
                continue;
            }
            let before = g.members.len();
            g.members.retain(|m| !new_members.contains(m));
            if g.members.len() != before {
                touched.insert(g.id);
            }
        }
        for id in &new_members {
            s.loners.remove(id);
            s.excluded.remove(id);
        }
        match target {
            MoveTarget::Group(g) => {
                let gi = Self::group_index(&s, g).unwrap_or(0);
                let grp = &mut s.groups[gi];
                let before = grp.members.len();
                for id in &new_members {
                    if !grp.members.contains(id) {
                        grp.members.push(*id);
                    }
                }
                if grp.members.len() != before {
                    touched.insert(g);
                }
            }
            MoveTarget::New => {
                let id = s.next_id;
                s.next_id += 1;
                s.groups.push(GroupState {
                    id,
                    name: None,
                    edited: true,
                    members: new_members.clone(),
                    matches: Vec::new(),
                    cohesion: 0.0,
                });
                touched.insert(id);
            }
            MoveTarget::Loners => s.loners.extend(new_members.iter().copied()),
            MoveTarget::Excluded => s.excluded.extend(new_members.iter().copied()),
        }
        self.settle(&mut s, &touched, oracle);
        if s.groups != self.state.groups
            || s.loners != self.state.loners
            || s.excluded != self.state.excluded
        {
            s.edited = true;
        }
        self.commit(s);
        Ok(())
    }

    fn real_group(&self, id: GroupId, what: &str) -> Result<usize, ArrangeError> {
        if id >= SINGLE_ID_BASE {
            return Err(ArrangeError(format!(
                "Only a group of two or more images can be {what}."
            )));
        }
        Self::visible_index(&self.state, id)
            .ok_or_else(|| ArrangeError("That group does not exist any more.".into()))
    }

    /// `merge_groups`: the first id keeps its name and identity.
    pub fn merge_groups(
        &mut self,
        ids: &[GroupId],
        oracle: &dyn Oracle,
    ) -> Result<(), ArrangeError> {
        let mut seen = HashSet::new();
        let ids: Vec<GroupId> = ids.iter().copied().filter(|i| seen.insert(*i)).collect();
        if ids.len() < 2 {
            return err("Select two or more groups to merge.");
        }
        for id in &ids {
            self.real_group(*id, "merged")?;
        }
        let mut s = self.state.clone();
        let mut members = Vec::new();
        for id in &ids {
            let gi = Self::group_index(&s, *id).unwrap_or(0);
            members.extend(s.groups[gi].members.iter().copied());
        }
        let first = Self::group_index(&s, ids[0]).unwrap_or(0);
        let name = s.groups[first].name.clone();
        let merged = build_group(ids[0], name, true, &members, oracle);
        let others: HashSet<GroupId> = ids[1..].iter().copied().collect();
        let touched: HashSet<GroupId> = others.clone();
        for g in &mut s.groups {
            if others.contains(&g.id) {
                g.members.clear();
            }
        }
        // The others disappear, unless they hold written files (then they
        // stay, not shown).
        self.settle(&mut s, &touched, oracle);
        let first = Self::group_index(&s, ids[0]).unwrap_or(0);
        s.groups[first] = merged;
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// `split_group`: the half with the exemplar keeps the id and the name.
    pub fn split_group(
        &mut self,
        id: GroupId,
        splitter: &dyn Splitter,
        oracle: &dyn Oracle,
    ) -> Result<(), ArrangeError> {
        let gi = self.real_group(id, "split")?;
        let g = &self.state.groups[gi];
        if g.members.len() < 2 {
            return err("A group of fewer than two images cannot be split.");
        }
        let (a, b) = splitter.split(&g.members);
        let mut all: Vec<FileId> = a.iter().chain(&b).copied().collect();
        all.sort_unstable();
        let mut want = g.members.clone();
        want.sort_unstable();
        if a.is_empty() || b.is_empty() || all != want {
            return err("This group cannot be split.");
        }
        let (keep, other) = if a.contains(&g.members[0]) {
            (a, b)
        } else {
            (b, a)
        };
        let mut s = self.state.clone();
        let new_id = s.next_id;
        s.next_id += 1;
        let name = s.groups[gi].name.clone();
        s.groups[gi].members = keep;
        s.groups.insert(
            gi + 1,
            GroupState {
                id: new_id,
                name: None,
                edited: true,
                members: other,
                matches: Vec::new(),
                cohesion: 0.0,
            },
        );
        s.groups[gi].name = name;
        let touched: HashSet<GroupId> = [id, new_id].into_iter().collect();
        self.settle(&mut s, &touched, oracle);
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// `dissolve_group`: every member goes back to "matches nothing".
    pub fn dissolve_group(&mut self, id: GroupId) -> Result<(), ArrangeError> {
        let gi = self.real_group(id, "dissolved")?;
        let mut s = self.state.clone();
        s.loners.extend(std::mem::take(&mut s.groups[gi].members));
        // Empty: it disappears, unless it holds written files (then it
        // stays, not shown).
        if self.written.values().any(|w| w.group == id) {
            s.groups[gi].matches.clear();
            s.groups[gi].edited = true;
        } else {
            s.groups.remove(gi);
        }
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// `rename_group`: see [`validate_name`]; a name another group uses
    /// (compared without case) is refused.
    pub fn rename_group(&mut self, id: GroupId, name: &str) -> Result<(), ArrangeError> {
        let gi = self.real_group(id, "named")?;
        let name = validate_name(name)?;
        if let Some(n) = &name {
            let lower = n.to_lowercase();
            if self.state.groups.iter().any(|g| {
                g.id != id
                    && !g.members.is_empty()
                    && g.name.as_ref().is_some_and(|x| x.to_lowercase() == lower)
            }) {
                return Err(ArrangeError(format!(
                    "Another group is already named \"{n}\"."
                )));
            }
        }
        let mut s = self.state.clone();
        s.groups[gi].name = name;
        self.commit(s);
        Ok(())
    }

    /// `set_loners`: one undo step; keeps the edits.
    pub fn set_loner_rule(&mut self, rule: LonerRule) -> Result<(), ArrangeError> {
        let mut s = self.state.clone();
        s.rule = rule;
        self.commit(s);
        Ok(())
    }

    /// `attach_loners`: one edit step. Rejects when no image can be
    /// attached.
    pub fn attach_loners(
        &mut self,
        attacher: &dyn Attacher,
        oracle: &dyn Oracle,
    ) -> Result<(), ArrangeError> {
        let loners: Vec<FileId> = self.state.loners.iter().copied().collect();
        // Shown groups only: an empty group (all written) takes no loner.
        let shown: Vec<usize> = (0..self.state.groups.len())
            .filter(|&i| !self.state.groups[i].members.is_empty())
            .collect();
        let groups: Vec<&[FileId]> = shown
            .iter()
            .map(|&i| self.state.groups[i].members.as_slice())
            .collect();
        if loners.is_empty() || groups.is_empty() {
            return err("There is no image that matches nothing, or no group to join.");
        }
        let picks = attacher.attach(&loners, &groups);
        let mut s = self.state.clone();
        let mut touched = HashSet::new();
        for (l, k) in picks {
            let Some(&gi) = shown.get(k) else {
                continue;
            };
            if s.loners.remove(&l) {
                s.groups[gi].members.push(l);
                touched.insert(s.groups[gi].id);
            }
        }
        if touched.is_empty() {
            return err("No image that matches nothing is near enough to a group.");
        }
        self.settle(&mut s, &touched, oracle);
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// A snapshot made current again: normalised against the written files,
    /// and group ids keep counting up (an id is never given twice).
    fn restore(&mut self, mut next: State, oracle: &dyn Oracle) -> State {
        next.next_id = next.next_id.max(self.state.next_id);
        Self::normalize(&mut next, &self.written, &self.all, oracle);
        std::mem::replace(&mut self.state, next)
    }

    /// `undo_edit`. Never brings a written file back.
    pub fn undo(&mut self, oracle: &dyn Oracle) -> Result<(), ArrangeError> {
        let Some(prev) = self.undo.pop() else {
            return err("There is nothing to undo.");
        };
        let cur = self.restore(prev, oracle);
        self.redo.push(cur);
        Ok(())
    }

    /// `redo_edit`. Never brings a written file back.
    pub fn redo(&mut self, oracle: &dyn Oracle) -> Result<(), ArrangeError> {
        let Some(next) = self.redo.pop() else {
            return err("There is nothing to redo.");
        };
        let cur = self.restore(next, oracle);
        self.undo.push(cur);
        Ok(())
    }

    /// The view: groups in their order with names, folder names and new
    /// names (IPC.md "New names").
    pub fn view(&self, oracle: &dyn Oracle) -> View {
        let s = &self.state;
        let mut order: Vec<&GroupState> =
            s.groups.iter().filter(|g| !g.members.is_empty()).collect();
        order.sort_by(|a, b| {
            b.members
                .len()
                .cmp(&a.members.len())
                .then(b.cohesion.total_cmp(&a.cohesion))
                .then_with(|| {
                    let ma = a.members.iter().min();
                    let mb = b.members.iter().min();
                    ma.cmp(&mb)
                })
                .then(a.id.cmp(&b.id))
        });
        // Written names: per prefix (without case) the highest index and the
        // count; the numbers that have written files; the number each group
        // that holds written files is pinned to.
        let mut top: HashMap<String, (u32, usize)> = HashMap::new();
        let mut reserved: HashSet<u64> = HashSet::new();
        let mut pinned: HashMap<GroupId, u64> = HashMap::new();
        for w in self.written.values() {
            let e = top.entry(w.prefix.to_lowercase()).or_insert((0, 0));
            e.0 = e.0.max(w.index);
            e.1 += 1;
            if let Some(n) = number_of(&w.prefix) {
                reserved.insert(n);
                let p = pinned.entry(w.group).or_insert(n);
                *p = (*p).min(n);
            }
        }
        let mut number = 0u64;
        let mut claimed: HashSet<u64> = HashSet::new();
        let mut next_name = |id: GroupId, custom: &Option<String>| -> (String, String, bool) {
            if let Some(n) = custom {
                return (n.clone(), n.clone(), true);
            }
            let n = match pinned.get(&id) {
                Some(&p) if claimed.insert(p) => p,
                _ => loop {
                    number += 1;
                    if !reserved.contains(&number) && claimed.insert(number) {
                        break number;
                    }
                },
            };
            (n.to_string(), format!("group_{n}"), false)
        };
        let members_of = |ids: &[FileId], matches: &[f64], name: &str| -> Vec<ViewMember> {
            let start = top.get(&name.to_lowercase()).map_or(0, |t| t.0);
            ids.iter()
                .zip(matches)
                .enumerate()
                .map(|(k, (&id, &m))| {
                    let index = start + k as u32 + 1;
                    ViewMember {
                        file_id: id,
                        exemplar: k == 0,
                        match_pct: m,
                        index,
                        new_name: format!("{name}_{index}{}", oracle.ext(id)),
                    }
                })
                .collect()
        };
        let written_under = |name: &str| top.get(&name.to_lowercase()).map_or(0, |t| t.1);
        let mut groups = Vec::new();
        for g in order {
            let (name, folder_name, custom) = next_name(g.id, &g.name);
            groups.push(ViewGroup {
                id: g.id,
                kind: GroupKind::Group,
                members: members_of(&g.members, &g.matches, &name),
                written: written_under(&name),
                name,
                folder_name,
                custom,
                cohesion: g.cohesion,
                edited: g.edited,
            });
        }
        let mut loners: Vec<FileId> = s.loners.iter().copied().collect();
        loners.sort_by_cached_key(|&id| (oracle.path_key(id), id));
        let mut omitted = Vec::new();
        match s.rule {
            LonerRule::Own => {
                for &id in &loners {
                    let (name, folder_name, custom) = next_name(SINGLE_ID_BASE + id, &None);
                    groups.push(ViewGroup {
                        id: SINGLE_ID_BASE + id,
                        kind: GroupKind::Single,
                        members: members_of(&[id], &[100.0], &name),
                        written: written_under(&name),
                        name,
                        folder_name,
                        custom,
                        cohesion: 100.0,
                        edited: false,
                    });
                }
            }
            LonerRule::Together if !loners.is_empty() => {
                let (ids, matches, cohesion) = described(&loners, oracle);
                let (name, folder_name, custom) = next_name(LONERS_GROUP_ID, &None);
                groups.push(ViewGroup {
                    id: LONERS_GROUP_ID,
                    kind: GroupKind::Loners,
                    members: members_of(&ids, &matches, &name),
                    written: written_under(&name),
                    name,
                    folder_name,
                    custom,
                    cohesion,
                    edited: false,
                });
            }
            LonerRule::Together => {}
            LonerRule::Omit => omitted = loners.clone(),
        }
        View {
            groups,
            excluded: s.excluded.iter().copied().collect(),
            omitted,
            loners,
            written: self.written.keys().copied().collect(),
            rule: s.rule,
            edited: s.edited,
            undo_depth: self.undo.len(),
            redo_depth: self.redo.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;

    /// Exemplar = lowest id; match from the id; path order is scrambled
    /// against id order; extensions vary in case.
    struct Fake;

    impl Oracle for Fake {
        fn describe(&self, members: &[FileId]) -> Description {
            let ex = *members.iter().min().unwrap_or(&0);
            let matches: Vec<(FileId, f64)> = members
                .iter()
                .map(|&m| {
                    (
                        m,
                        if m == ex {
                            100.0
                        } else {
                            f64::from(50 + (m * 7) % 50)
                        },
                    )
                })
                .collect();
            let others: Vec<f64> = matches.iter().filter(|m| m.0 != ex).map(|m| m.1).collect();
            let cohesion = if others.is_empty() {
                100.0
            } else {
                (others.iter().sum::<f64>() / others.len() as f64 * 10.0).round() / 10.0
            };
            Description {
                exemplar: ex,
                matches,
                cohesion,
            }
        }
        fn path_key(&self, id: FileId) -> String {
            format!("c:\\p\\{:05}", (id * 37) % 1000)
        }
        fn ext(&self, id: FileId) -> String {
            [".jpg", ".JPG", ".png"][id as usize % 3].into()
        }
    }

    impl Splitter for Fake {
        fn split(&self, members: &[FileId]) -> (Vec<FileId>, Vec<FileId>) {
            let mut m = members.to_vec();
            m.sort_unstable();
            let b = m.split_off(m.len() / 2);
            (m, b)
        }
    }

    impl Attacher for Fake {
        fn attach(&self, loners: &[FileId], groups: &[&[FileId]]) -> Vec<(FileId, usize)> {
            loners
                .iter()
                .filter(|l| *l % 5 == 0)
                .map(|&l| (l, l as usize % groups.len()))
                .collect()
        }
    }

    fn start(rule: LonerRule) -> Arrangement {
        let all: Vec<FileId> = (0..20).collect();
        Arrangement::from_clusters(
            vec![vec![0, 1, 2, 3], vec![4, 5], vec![6, 7, 8], vec![9]],
            &all,
            rule,
            &Fake,
        )
    }

    #[test]
    fn numbering_and_new_names() {
        let a = start(LonerRule::Own);
        let v = a.view(&Fake);
        assert_eq!(v.groups[0].kind, GroupKind::Group);
        assert_eq!(v.groups[0].members.len(), 4);
        assert_eq!(v.groups[1].members.len(), 3);
        assert_eq!(v.groups[2].members.len(), 2);
        assert_eq!(v.groups[0].name, "1");
        assert_eq!(v.groups[0].folder_name, "group_1");
        assert_eq!(v.groups[0].members[0].new_name, "1_1.jpg");
        assert!(v.groups[0].members[0].exemplar);
        assert_eq!(v.groups[0].members[0].match_pct, 100.0);
        // Singles follow in path order and continue the numbering.
        let singles: Vec<&ViewGroup> = v
            .groups
            .iter()
            .filter(|g| g.kind == GroupKind::Single)
            .collect();
        assert_eq!(singles.len(), 11);
        assert_eq!(singles[0].name, "4");
        let keys: Vec<String> = singles
            .iter()
            .map(|g| Fake.path_key(g.members[0].file_id))
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(
            singles[0].id,
            SINGLE_ID_BASE + singles[0].members[0].file_id
        );
        // Member order: exemplar, then match descending.
        let g = &v.groups[0];
        assert!(
            g.members[1..]
                .windows(2)
                .all(|w| w[0].match_pct >= w[1].match_pct)
        );
        // A custom name takes no number; the numbers have no gap.
        let mut a = a;
        let id = v.groups[1].id;
        a.rename_group(id, "  Beach.  ").unwrap();
        let v = a.view(&Fake);
        assert_eq!(v.groups[1].name, "Beach");
        assert_eq!(v.groups[1].folder_name, "Beach");
        assert!(v.groups[1].custom);
        assert_eq!(v.groups[1].members[0].new_name, "Beach_1.jpg");
        assert_eq!(v.groups[2].name, "2");
        assert_eq!(v.groups[3].name, "3");
        // Together: one last group with the next number; omit: none.
        a.set_loner_rule(LonerRule::Together).unwrap();
        let v = a.view(&Fake);
        let last = v.groups.last().unwrap();
        assert_eq!(
            (last.kind, last.id, last.name.as_str()),
            (GroupKind::Loners, LONERS_GROUP_ID, "3")
        );
        assert_eq!(last.members.len(), 11);
        a.set_loner_rule(LonerRule::Omit).unwrap();
        let v = a.view(&Fake);
        assert_eq!(v.groups.len(), 3);
        assert_eq!(v.omitted.len(), 11);
    }

    #[test]
    fn edits_follow_the_rules() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let big = v.groups[0].id;
        let pair = v.groups[2].id;
        // Moving one of a pair away leaves a single image: it becomes a loner.
        a.move_files(&[4], MoveTarget::Group(big), &Fake).unwrap();
        let v = a.view(&Fake);
        assert!(v.groups.iter().all(|g| g.id != pair));
        assert!(v.loners.contains(&5));
        assert_eq!(v.groups[0].members.len(), 5);
        assert!(v.groups[0].edited && v.edited);
        // A single's view id as the target makes a new group with it.
        a.move_files(&[10], MoveTarget::Group(SINGLE_ID_BASE + 11), &Fake)
            .unwrap();
        let v = a.view(&Fake);
        assert!(v.groups.iter().any(|g| g.kind == GroupKind::Group
            && g.members.iter().map(|m| m.file_id).collect::<BTreeSet<_>>() == [10, 11].into()));
        // Excluded files are left out of the view groups.
        a.move_files(&[0], MoveTarget::Excluded, &Fake).unwrap();
        assert_eq!(a.view(&Fake).excluded, vec![0]);
        // Errors.
        assert!(a.move_files(&[], MoveTarget::Loners, &Fake).is_err());
        assert!(a.move_files(&[99], MoveTarget::Loners, &Fake).is_err());
        assert!(a.move_files(&[12], MoveTarget::New, &Fake).is_err());
        assert!(a.move_files(&[12], MoveTarget::Group(777), &Fake).is_err());
        assert!(a.merge_groups(&[big], &Fake).is_err());
        assert!(a.split_group(SINGLE_ID_BASE + 12, &Fake, &Fake).is_err());
        // Merge: the first keeps its identity and name.
        let ids: Vec<GroupId> = a
            .view(&Fake)
            .groups
            .iter()
            .filter(|g| g.kind == GroupKind::Group)
            .map(|g| g.id)
            .collect();
        a.rename_group(ids[1], "Second").unwrap();
        a.merge_groups(&[ids[1], ids[0]], &Fake).unwrap();
        let v = a.view(&Fake);
        let m = v.groups.iter().find(|g| g.id == ids[1]).unwrap();
        assert_eq!(m.name, "Second");
        assert!(v.groups.iter().all(|g| g.id != ids[0]));
        // Split: the half with the exemplar keeps id and name.
        a.split_group(ids[1], &Fake, &Fake).unwrap();
        let v = a.view(&Fake);
        let kept = v.groups.iter().find(|g| g.id == ids[1]).unwrap();
        assert_eq!(kept.name, "Second");
        // Dissolve.
        a.dissolve_group(ids[1]).unwrap();
        assert!(a.view(&Fake).groups.iter().all(|g| g.id != ids[1]));
        // Undo all the way back, then redo.
        let depth = a.undo_depth();
        for _ in 0..depth {
            a.undo(&Fake).unwrap();
        }
        assert!(a.undo(&Fake).is_err());
        assert_eq!(
            a.view(&Fake).groups,
            start(LonerRule::Own).view(&Fake).groups
        );
        a.redo(&Fake).unwrap();
        assert_eq!(a.redo_depth(), depth - 1);
    }

    #[test]
    fn rename_validation() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let (g1, g2) = (v.groups[0].id, v.groups[1].id);
        for bad in [
            "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "a\u{7}b", "CON",
            "con.txt", "Nul", "COM1", "lpt9.jpg", "123", " 42 ", "group_3",
        ] {
            assert!(a.rename_group(g1, bad).is_err(), "{bad:?}");
        }
        assert!(a.rename_group(g1, &"x".repeat(81)).is_err());
        a.rename_group(g1, &"x".repeat(80)).unwrap();
        a.rename_group(g1, "COM10").unwrap();
        a.rename_group(g1, "Sea").unwrap();
        let e = a.rename_group(g2, " sea ").unwrap_err();
        assert!(e.0.contains("already"), "{e}");
        a.rename_group(g1, " .. ").unwrap();
        assert_eq!(a.view(&Fake).groups[0].name, "1", "back to the number");
        let e = a.rename_group(g1, "2024").unwrap_err();
        assert!(e.0.contains("numbering"));
        let depth = a.undo_depth();
        a.rename_group(g1, "").unwrap();
        assert_eq!(a.undo_depth(), depth, "no change, no step");
    }

    #[test]
    fn attach_loners_is_one_step() {
        let mut a = start(LonerRule::Own);
        let before = a.undo_depth();
        a.attach_loners(&Fake, &Fake).unwrap();
        assert_eq!(a.undo_depth(), before + 1);
        let v = a.view(&Fake);
        assert!(!v.loners.contains(&10) && !v.loners.contains(&15));
        assert!(
            a.attach_loners(&Fake, &Fake).is_err(),
            "nothing left to attach"
        );
    }

    #[test]
    fn undo_stack_is_capped() {
        let mut a = start(LonerRule::Own);
        for k in 0..150 {
            a.set_loner_rule(if k % 2 == 0 {
                LonerRule::Omit
            } else {
                LonerRule::Own
            })
            .unwrap();
        }
        assert_eq!(a.undo_depth(), MAX_UNDO);
    }

    /// Every file is in exactly one of group / loners / excluded / omitted /
    /// written; the names of the written files and the names the view gives
    /// now are unique without case (stems, so also without the extension).
    fn check_invariants(a: &Arrangement, v: &View, all: usize) {
        let mut seen: HashSet<FileId> = HashSet::new();
        let mut gids: HashSet<GroupId> = HashSet::new();
        let mut names: HashSet<String> = HashSet::new();
        let holders: HashSet<GroupId> = a.written().values().map(|w| w.group).collect();
        for (id, w) in a.written() {
            assert!(seen.insert(*id), "written file {id} twice");
            assert!(
                names.insert(format!("{}_{}", w.prefix, w.index).to_lowercase()),
                "written name {}_{} twice",
                w.prefix,
                w.index
            );
        }
        assert_eq!(v.written, a.written().keys().copied().collect::<Vec<_>>());
        for g in &v.groups {
            assert!(gids.insert(g.id), "group id {} twice", g.id);
            if g.kind == GroupKind::Group {
                let least = if holders.contains(&g.id) { 1 } else { 2 };
                assert!(
                    g.members.len() >= least,
                    "group {} has {}",
                    g.id,
                    g.members.len()
                );
            }
            assert_eq!(g.members.iter().filter(|m| m.exemplar).count(), 1);
            assert!(g.members[0].exemplar);
            let under = a
                .written()
                .values()
                .filter(|w| w.prefix.to_lowercase() == g.name.to_lowercase())
                .count();
            assert_eq!(g.written, under, "group {} written count", g.id);
            for m in &g.members {
                assert!(seen.insert(m.file_id), "file {} twice", m.file_id);
                let stem = format!("{}_{}", g.name, m.index);
                assert_eq!(m.new_name, format!("{stem}{}", Fake.ext(m.file_id)));
                assert!(
                    names.insert(stem.to_lowercase()),
                    "name {} twice",
                    m.new_name
                );
            }
        }
        for id in v.excluded.iter().chain(&v.omitted) {
            assert!(seen.insert(*id), "file {id} twice");
        }
        assert_eq!(seen.len(), all, "every file is somewhere");
        // Loners are exactly the singles / the loners group / the omitted.
        let n_loner_views: usize = v
            .groups
            .iter()
            .filter(|g| g.kind != GroupKind::Group)
            .map(|g| g.members.len())
            .sum::<usize>()
            + v.omitted.len();
        assert_eq!(n_loner_views, v.loners.len());
    }

    /// The property test: 2,000 seeded random edits. After every step the
    /// invariants hold, and every step that changed something is undone to
    /// exactly the view before it and redone to exactly the view after it.
    #[test]
    fn property_random_edit_sequences() {
        let n = 60u32;
        let all: Vec<FileId> = (0..n).collect();
        let mut rng = Rng::new(42);
        let clusters: Vec<Vec<FileId>> = (0..12).map(|c| (c * 4..c * 4 + 4).collect()).collect();
        let mut a = Arrangement::from_clusters(clusters, &all, LonerRule::Own, &Fake);
        let mut ok_steps = 0;
        let words = [
            "Beach",
            "beach",
            "Hills",
            "x",
            "CON",
            "12",
            "a|b",
            "",
            "Trip.2024",
            "group_1",
        ];
        for step in 0..2_000 {
            let before = a.view(&Fake);
            let real: Vec<GroupId> = before
                .groups
                .iter()
                .filter(|g| g.kind == GroupKind::Group)
                .map(|g| g.id)
                .collect();
            let any_group = |rng: &mut Rng| -> GroupId {
                if real.is_empty() || rng.chance(0.1) {
                    rng.below(5) as GroupId + 900
                } else {
                    real[rng.below(real.len() as u64) as usize]
                }
            };
            let op = rng.below(100);
            let r = match op {
                0..=34 => {
                    let k = 1 + rng.below(4) as usize;
                    let ids: Vec<FileId> =
                        (0..k).map(|_| rng.below(u64::from(n)) as FileId).collect();
                    let t = match rng.below(6) {
                        0 => MoveTarget::New,
                        1 => MoveTarget::Loners,
                        2 => MoveTarget::Excluded,
                        3 if !before.loners.is_empty() => MoveTarget::Group(
                            SINGLE_ID_BASE
                                + before.loners[rng.below(before.loners.len() as u64) as usize],
                        ),
                        _ => MoveTarget::Group(any_group(&mut rng)),
                    };
                    a.move_files(&ids, t, &Fake)
                }
                35..=44 => {
                    let k = 1 + rng.below(3) as usize;
                    let ids: Vec<GroupId> = (0..k).map(|_| any_group(&mut rng)).collect();
                    a.merge_groups(&ids, &Fake)
                }
                45..=54 => a.split_group(any_group(&mut rng), &Fake, &Fake),
                55..=60 => a.dissolve_group(any_group(&mut rng)),
                61..=72 => {
                    let w = words[rng.below(words.len() as u64) as usize];
                    a.rename_group(any_group(&mut rng), w)
                }
                73..=78 => a.set_loner_rule(
                    [LonerRule::Own, LonerRule::Together, LonerRule::Omit][rng.below(3) as usize],
                ),
                79..=82 => a.attach_loners(&Fake, &Fake),
                83..=91 => a.undo(&Fake),
                _ => a.redo(&Fake),
            };
            let after = a.view(&Fake);
            check_invariants(&a, &after, n as usize);
            if r.is_err() {
                assert_eq!(
                    after, before,
                    "a refused edit changed something at step {step}"
                );
                continue;
            }
            ok_steps += 1;
            if op <= 82 && after.undo_depth > 0 && after != before {
                a.undo(&Fake).unwrap();
                let mut back = a.view(&Fake);
                back.redo_depth = before.redo_depth;
                back.undo_depth = before.undo_depth;
                assert_eq!(back.groups, before.groups, "undo at step {step}");
                assert_eq!(back, before, "undo at step {step}");
                a.redo(&Fake).unwrap();
                assert_eq!(a.view(&Fake), after, "redo at step {step}");
            }
        }
        assert!(ok_steps > 600, "only {ok_steps} edits went through");
    }

    // ---- written files (IPC.md "Writing part of the arrangement") -------

    /// Marks `ids` written by output `op`, with the names of the view now.
    fn write(a: &mut Arrangement, ids: &[FileId], op: u64) -> usize {
        let v = a.view(&Fake);
        a.mark_written(&v, ids, op, &Fake)
    }

    fn group_by_id(v: &View, id: GroupId) -> Option<&ViewGroup> {
        v.groups.iter().find(|g| g.id == id)
    }

    fn stems(g: &ViewGroup) -> Vec<String> {
        g.members
            .iter()
            .map(|m| format!("{}_{}", g.name, m.index))
            .collect()
    }

    #[test]
    fn a_partly_written_group_counts_on() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let g1 = v.groups[0].id;
        let order: Vec<FileId> = v.groups[0].members.iter().map(|m| m.file_id).collect();
        assert_eq!(stems(&v.groups[0]), ["1_1", "1_2", "1_3", "1_4"]);
        assert_eq!(write(&mut a, &order[..3], 1), 3);
        let v = a.view(&Fake);
        let g = group_by_id(&v, g1).unwrap();
        assert_eq!(
            (g.kind, g.name.as_str(), g.written),
            (GroupKind::Group, "1", 3)
        );
        assert_eq!(g.members.len(), 1, "one image left: still a group");
        assert_eq!(stems(g), ["1_4"]);
        assert_eq!(g.members[0].new_name, format!("1_4{}", Fake.ext(order[3])));
        assert_eq!(v.written, {
            let mut w = order[..3].to_vec();
            w.sort_unstable();
            w
        });
        check_invariants(&a, &v, 20);
        // Written files cannot be edited.
        assert!(
            a.move_files(&[order[0]], MoveTarget::Loners, &Fake)
                .is_err()
        );
        // The rest of the group, then the group is not shown any more.
        assert_eq!(write(&mut a, &order[3..], 2), 1);
        let v = a.view(&Fake);
        assert!(group_by_id(&v, g1).is_none());
        assert!(v.groups.iter().all(|g| g.name != "1"));
        assert_eq!(a.written()[&order[3]].index, 4);
        check_invariants(&a, &v, 20);
    }

    #[test]
    fn a_two_image_group_with_one_written_stays_a_group() {
        let all: Vec<FileId> = (0..4).collect();
        let mut a =
            Arrangement::from_clusters(vec![vec![0, 1], vec![2, 3]], &all, LonerRule::Own, &Fake);
        let v = a.view(&Fake);
        let g = v.groups[0].clone();
        assert_eq!(g.name, "1");
        write(&mut a, &[g.members[0].file_id], 1);
        let v = a.view(&Fake);
        let now = group_by_id(&v, g.id).unwrap();
        assert_eq!((now.kind, now.name.as_str()), (GroupKind::Group, "1"));
        assert_eq!(stems(now), ["1_2"]);
        let other = v.groups.iter().find(|x| x.id != g.id).unwrap();
        assert_eq!(other.name, "2");
        assert!(v.loners.is_empty());
        check_invariants(&a, &v, 4);
        // An edit that empties it hides it (it holds a written file).
        let last = now.members[0].file_id;
        a.move_files(&[last], MoveTarget::Group(other.id), &Fake)
            .unwrap();
        let v = a.view(&Fake);
        assert!(group_by_id(&v, g.id).is_none());
        check_invariants(&a, &v, 4);
        // The undo of the output brings the file back into it; a group of
        // one with nothing written follows the usual rule: a loner.
        let first = g.members[0].file_id;
        assert_eq!(a.unwrite(&[first], 1, &Fake), [first]);
        let v = a.view(&Fake);
        assert!(group_by_id(&v, g.id).is_none());
        assert_eq!(v.loners, [first]);
        check_invariants(&a, &v, 4);
    }

    #[test]
    fn a_whole_group_written_and_undone_comes_back_the_same() {
        let mut a = start(LonerRule::Own);
        let v0 = a.view(&Fake);
        let g2 = v0.groups[1].clone();
        assert_eq!(g2.name, "2");
        let ids: Vec<FileId> = g2.members.iter().map(|m| m.file_id).collect();
        assert_eq!(write(&mut a, &ids, 5), 3);
        let v = a.view(&Fake);
        assert!(group_by_id(&v, g2.id).is_none(), "hidden");
        assert!(v.groups.iter().all(|g| g.name != "2"), "2 is skipped");
        assert_eq!(v.groups[1].name, "3");
        // The undo of another operation changes nothing.
        assert!(a.unwrite(&ids, 4, &Fake).is_empty());
        let mut back = a.unwrite(&ids, 5, &Fake);
        back.sort_unstable();
        assert_eq!(back, [6, 7, 8]);
        assert_eq!(a.view(&Fake), v0, "the same group id with the same names");
    }

    #[test]
    fn numbers_with_written_files_are_skipped_after_edits_and_a_regroup() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let pair = v.groups[2].id; // [4, 5], "3"
        let g2: Vec<FileId> = v.groups[1].members.iter().map(|m| m.file_id).collect();
        write(&mut a, &g2, 1);
        let names = |a: &Arrangement| -> Vec<String> {
            a.view(&Fake)
                .groups
                .iter()
                .map(|g| g.name.clone())
                .collect()
        };
        assert!(!names(&a).contains(&"2".to_string()));
        // The pair grows to the size of group 1: by size it would be second.
        a.move_files(&[10, 11], MoveTarget::Group(pair), &Fake)
            .unwrap();
        let v = a.view(&Fake);
        assert_eq!(group_by_id(&v, pair).unwrap().members.len(), 4);
        assert!(!names(&a).contains(&"2".to_string()));
        assert_eq!(v.groups[0].name, "1");
        assert_eq!(v.groups[1].name, "3");
        check_invariants(&a, &v, 20);
        // undo / redo of edits never bring the written files back.
        a.undo(&Fake).unwrap();
        assert!(!names(&a).contains(&"2".to_string()));
        a.redo(&Fake).unwrap();
        check_invariants(&a, &a.view(&Fake), 20);
        // A regroup groups the remaining files only (6 is written: dropped).
        assert_eq!(a.remaining().len(), 17);
        a.regroup(
            vec![vec![4, 5, 6, 10], vec![12, 13], vec![0, 1, 2, 3]],
            &Fake,
        );
        let v = a.view(&Fake);
        assert!(!v.edited && v.undo_depth == 0);
        assert_eq!(v.written, g2);
        assert_eq!(v.groups[0].members.len(), 4);
        assert!(!names(&a).contains(&"2".to_string()));
        assert_eq!(
            names(&a)[..3],
            ["1".to_string(), "3".to_string(), "4".to_string()]
        );
        assert!(
            v.groups
                .iter()
                .filter(|g| g.kind == GroupKind::Group)
                .all(|g| g.id > 3),
            "new ids continue after the old ones"
        );
        check_invariants(&a, &v, 20);
        assert_eq!(a.written()[&g2[0]].prefix, "2");
    }

    #[test]
    fn custom_names_count_on_and_a_rename_onto_a_written_name_too() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let (g1, g2) = (v.groups[0].id, v.groups[1].id);
        a.rename_group(g1, "Beach").unwrap();
        let order: Vec<FileId> = v.groups[0].members.iter().map(|m| m.file_id).collect();
        write(&mut a, &order[..2], 1);
        let v = a.view(&Fake);
        let g = group_by_id(&v, g1).unwrap();
        assert_eq!(stems(g), ["Beach_3", "Beach_4"]);
        assert_eq!(g.written, 2);
        // Numbered groups do not move up into a name: "1" is free.
        assert_eq!(group_by_id(&v, g2).unwrap().name, "1");
        write(&mut a, &order[2..], 2);
        // Another group takes the name (any case): it counts on after the
        // written ones, and the rename is not rejected.
        a.rename_group(g2, "beach").unwrap();
        let v = a.view(&Fake);
        let g = group_by_id(&v, g2).unwrap();
        assert_eq!(stems(g), ["beach_5", "beach_6", "beach_7"]);
        assert_eq!(g.folder_name, "beach");
        assert_eq!(g.written, 4);
        check_invariants(&a, &v, 20);
        // The undo of the second output brings Beach back; its name went to
        // the other group, so it returns to the numbering.
        a.unwrite(&order[2..], 2, &Fake);
        let v = a.view(&Fake);
        let back = group_by_id(&v, g1).unwrap();
        assert!(!back.custom);
        check_invariants(&a, &v, 20);
    }

    #[test]
    fn undo_of_a_partial_output_brings_exactly_those_files_back() {
        let mut a = start(LonerRule::Own);
        let v = a.view(&Fake);
        let g1 = v.groups[0].id;
        let order: Vec<FileId> = v.groups[0].members.iter().map(|m| m.file_id).collect();
        write(&mut a, &order[..2], 1);
        let single = v
            .groups
            .iter()
            .find(|g| g.kind == GroupKind::Single)
            .unwrap()
            .members[0]
            .file_id;
        write(&mut a, &[single], 2);
        assert!(!a.view(&Fake).loners.contains(&single));
        // Output 2: the single goes back to "matches nothing".
        assert_eq!(a.unwrite(&[single], 2, &Fake), [single]);
        assert!(a.view(&Fake).loners.contains(&single));
        // Output 1: one file put back, the other refused (it stays written).
        assert_eq!(a.unwrite(&[order[0]], 1, &Fake), [order[0]]);
        let v = a.view(&Fake);
        let g = group_by_id(&v, g1).unwrap();
        assert!(g.members.iter().any(|m| m.file_id == order[0]));
        assert!(a.written().contains_key(&order[1]));
        assert_eq!(v.written, [order[1]]);
        // Still pinned at 1; the members count on after the written index 2.
        assert_eq!(g.name, "1");
        assert!(g.members.iter().all(|m| m.index > 2));
        check_invariants(&a, &v, 20);
    }

    /// The property test of the written state: seeded random edits, partial
    /// outputs, undo and redo of edits, undo of outputs (some files
    /// refused) and regroups. Invariants after every step (see
    /// [`check_invariants`]); an edit step (or its undo or redo) never
    /// changes the written files; an undone output's files are back.
    #[test]
    fn property_partial_outputs_edits_and_undos() {
        let n = 60u32;
        let all: Vec<FileId> = (0..n).collect();
        let mut rng = Rng::new(4242);
        let clusters: Vec<Vec<FileId>> = (0..12).map(|c| (c * 4..c * 4 + 4).collect()).collect();
        let mut a = Arrangement::from_clusters(clusters, &all, LonerRule::Own, &Fake);
        let words = ["Beach", "beach", "Hills", "x", "", "Trip.2024"];
        // Outputs with files still written, newest last.
        let mut ops: Vec<(u64, Vec<FileId>)> = Vec::new();
        let mut next_op = 1u64;
        let (mut outputs, mut undone, mut regroups, mut edits) = (0, 0, 0, 0);
        for step in 0..4_000 {
            let before = a.view(&Fake);
            let written_before = a.written().clone();
            let real: Vec<GroupId> = before
                .groups
                .iter()
                .filter(|g| g.kind == GroupKind::Group)
                .map(|g| g.id)
                .collect();
            let any_group = |rng: &mut Rng| -> GroupId {
                if real.is_empty() || rng.chance(0.1) {
                    rng.below(5) as GroupId + 900
                } else {
                    real[rng.below(real.len() as u64) as usize]
                }
            };
            let op = rng.below(100);
            let mut edit = true;
            let r = match op {
                0..=24 => {
                    let k = 1 + rng.below(4) as usize;
                    let ids: Vec<FileId> =
                        (0..k).map(|_| rng.below(u64::from(n)) as FileId).collect();
                    let t = match rng.below(6) {
                        0 => MoveTarget::New,
                        1 => MoveTarget::Loners,
                        2 => MoveTarget::Excluded,
                        3 if !before.loners.is_empty() => MoveTarget::Group(
                            SINGLE_ID_BASE
                                + before.loners[rng.below(before.loners.len() as u64) as usize],
                        ),
                        _ => MoveTarget::Group(any_group(&mut rng)),
                    };
                    a.move_files(&ids, t, &Fake)
                }
                25..=31 => {
                    let k = 1 + rng.below(3) as usize;
                    let ids: Vec<GroupId> = (0..k).map(|_| any_group(&mut rng)).collect();
                    a.merge_groups(&ids, &Fake)
                }
                32..=37 => a.split_group(any_group(&mut rng), &Fake, &Fake),
                38..=41 => a.dissolve_group(any_group(&mut rng)),
                42..=49 => {
                    let w = words[rng.below(words.len() as u64) as usize];
                    a.rename_group(any_group(&mut rng), w)
                }
                50..=53 => a.set_loner_rule(
                    [LonerRule::Own, LonerRule::Together, LonerRule::Omit][rng.below(3) as usize],
                ),
                54..=56 => a.attach_loners(&Fake, &Fake),
                57..=64 => a.undo(&Fake),
                65..=71 => a.redo(&Fake),
                72..=85 => {
                    // A partial output: a random selection, plus files that
                    // cannot be written.
                    edit = false;
                    let p = 0.05 + rng.below(30) as f64 / 100.0;
                    let mut ids: Vec<FileId> = before
                        .groups
                        .iter()
                        .flat_map(|g| g.members.iter().map(|m| m.file_id))
                        .filter(|_| rng.chance(p))
                        .collect();
                    ids.extend(before.excluded.first());
                    ids.extend(before.omitted.first());
                    ids.extend(before.written.first());
                    ids.push(999);
                    let marked = a.mark_written(&before, &ids, next_op, &Fake);
                    let mut files = Vec::new();
                    for g in &before.groups {
                        for m in &g.members {
                            if let Some(w) = a.written().get(&m.file_id)
                                && w.op == next_op
                            {
                                assert_eq!(
                                    (w.prefix.as_str(), w.index, w.group),
                                    (g.name.as_str(), m.index, g.id),
                                    "step {step}: written under its view name"
                                );
                                files.push(m.file_id);
                            }
                        }
                    }
                    assert_eq!(files.len(), marked, "step {step}");
                    if marked > 0 {
                        ops.push((next_op, files));
                        outputs += 1;
                    }
                    next_op += 1;
                    Ok(())
                }
                86..=95 => {
                    // The undo of the newest output; some files refused.
                    edit = false;
                    if let Some((opid, files)) = ops.last().cloned() {
                        let put: Vec<FileId> =
                            files.iter().copied().filter(|_| rng.chance(0.7)).collect();
                        let mut back = a.unwrite(&put, opid, &Fake);
                        back.sort_unstable();
                        let mut want = put.clone();
                        want.sort_unstable();
                        assert_eq!(back, want, "step {step}");
                        let v = a.view(&Fake);
                        for f in &put {
                            assert!(!a.written().contains_key(f), "step {step}");
                            let from = written_before[f].group;
                            match v
                                .groups
                                .iter()
                                .find(|g| g.kind == GroupKind::Group && g.id == from)
                            {
                                Some(g) => assert!(
                                    g.members.iter().any(|m| m.file_id == *f),
                                    "step {step}: {f} back in its group"
                                ),
                                None => assert!(
                                    v.loners.contains(f),
                                    "step {step}: {f} back to matches nothing"
                                ),
                            }
                        }
                        let left: Vec<FileId> =
                            files.into_iter().filter(|f| !put.contains(f)).collect();
                        for f in &left {
                            assert_eq!(a.written()[f].op, opid, "step {step}: refused stays");
                        }
                        if left.is_empty() {
                            ops.pop();
                        } else if let Some(last) = ops.last_mut() {
                            last.1 = left;
                        }
                        undone += 1;
                    }
                    Ok(())
                }
                _ => {
                    // A regroup of the remaining files.
                    edit = false;
                    let rem = a.remaining();
                    let mut cl: Vec<Vec<FileId>> = Vec::new();
                    let mut i = 0;
                    while i < rem.len() {
                        let k = 1 + rng.below(5) as usize;
                        cl.push(rem[i..(i + k).min(rem.len())].to_vec());
                        i += k;
                    }
                    // A written file in a cluster is dropped.
                    if let Some(&w) = before.written.first()
                        && let Some(c) = cl.first_mut()
                    {
                        c.push(w);
                    }
                    a.regroup(cl, &Fake);
                    regroups += 1;
                    Ok(())
                }
            };
            let after = a.view(&Fake);
            check_invariants(&a, &after, n as usize);
            if !edit {
                continue;
            }
            assert_eq!(
                a.written(),
                &written_before,
                "an edit changed the written files at step {step}"
            );
            if r.is_err() {
                assert_eq!(
                    after, before,
                    "a refused edit changed something at step {step}"
                );
                continue;
            }
            edits += 1;
            if op <= 56 && after.undo_depth > 0 && after != before {
                a.undo(&Fake).unwrap();
                let mut back = a.view(&Fake);
                back.redo_depth = before.redo_depth;
                back.undo_depth = before.undo_depth;
                assert_eq!(back, before, "undo at step {step}");
                a.redo(&Fake).unwrap();
                assert_eq!(a.view(&Fake), after, "redo at step {step}");
                assert_eq!(a.written(), &written_before);
            }
        }
        assert!(
            outputs > 100 && undone > 100 && regroups > 50 && edits > 800,
            "outputs {outputs}, undone {undone}, regroups {regroups}, edits {edits}"
        );
    }
}
