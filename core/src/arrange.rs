//! The editable arrangement: how the images are put into groups, first by
//! the engine, then by the user (move, merge, split, dissolve, rename,
//! attach loners, the loner rule), with an undo and a redo stack of whole
//! states (IPC.md "Grouping and edits" and "New names").
//!
//! The arrangement knows no vectors: the exemplar, the matches and the
//! cohesion of a group come from an [`Oracle`], the split from a
//! [`Splitter`] and the loner attachment from an [`Attacher`] (the engine's
//! are in [`crate::cluster`]).

use std::collections::{BTreeSet, HashMap, HashSet};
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
    /// `<group name>_<n><ext>`.
    pub new_name: String,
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

    /// The members of each real group (kind "group"), in state order.
    pub fn group_members(&self) -> Vec<(GroupId, Vec<FileId>)> {
        self.state
            .groups
            .iter()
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

    /// Rebuilds the touched groups: an empty one disappears, one with a
    /// single image becomes a loner, the others are described again and
    /// marked edited.
    fn settle(state: &mut State, touched: &HashSet<GroupId>, oracle: &dyn Oracle) {
        let mut kept = Vec::with_capacity(state.groups.len());
        for g in std::mem::take(&mut state.groups) {
            if !touched.contains(&g.id) {
                kept.push(g);
                continue;
            }
            match g.members.len() {
                0 => {}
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
                if Self::group_index(&s, g).is_none() {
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
        Self::settle(&mut s, &touched, oracle);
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
        Self::group_index(&self.state, id)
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
        s.groups.retain(|g| !ids[1..].contains(&g.id));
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
        Self::settle(&mut s, &touched, oracle);
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// `dissolve_group`: every member goes back to "matches nothing".
    pub fn dissolve_group(&mut self, id: GroupId) -> Result<(), ArrangeError> {
        let gi = self.real_group(id, "dissolved")?;
        let mut s = self.state.clone();
        let g = s.groups.remove(gi);
        s.loners.extend(g.members);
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
            if self
                .state
                .groups
                .iter()
                .any(|g| g.id != id && g.name.as_ref().is_some_and(|x| x.to_lowercase() == lower))
            {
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
        let groups: Vec<&[FileId]> = self
            .state
            .groups
            .iter()
            .map(|g| g.members.as_slice())
            .collect();
        if loners.is_empty() || groups.is_empty() {
            return err("There is no image that matches nothing, or no group to join.");
        }
        let picks = attacher.attach(&loners, &groups);
        let mut s = self.state.clone();
        let mut touched = HashSet::new();
        for (l, gi) in picks {
            if gi < s.groups.len() && s.loners.remove(&l) {
                s.groups[gi].members.push(l);
                touched.insert(s.groups[gi].id);
            }
        }
        if touched.is_empty() {
            return err("No image that matches nothing is near enough to a group.");
        }
        Self::settle(&mut s, &touched, oracle);
        s.edited = true;
        self.commit(s);
        Ok(())
    }

    /// `undo_edit`.
    pub fn undo(&mut self) -> Result<(), ArrangeError> {
        let Some(prev) = self.undo.pop() else {
            return err("There is nothing to undo.");
        };
        let cur = std::mem::replace(&mut self.state, prev);
        self.redo.push(cur);
        Ok(())
    }

    /// `redo_edit`.
    pub fn redo(&mut self) -> Result<(), ArrangeError> {
        let Some(next) = self.redo.pop() else {
            return err("There is nothing to redo.");
        };
        let cur = std::mem::replace(&mut self.state, next);
        self.undo.push(cur);
        Ok(())
    }

    /// The view: groups in their order with names, folder names and new
    /// names (IPC.md "New names").
    pub fn view(&self, oracle: &dyn Oracle) -> View {
        let s = &self.state;
        let mut order: Vec<&GroupState> = s.groups.iter().collect();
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
        let mut number = 0u32;
        let mut next_name = |custom: &Option<String>| -> (String, String, bool) {
            match custom {
                Some(n) => (n.clone(), n.clone(), true),
                None => {
                    number += 1;
                    (number.to_string(), format!("group_{number}"), false)
                }
            }
        };
        let members_of = |ids: &[FileId], matches: &[f64], name: &str| -> Vec<ViewMember> {
            ids.iter()
                .zip(matches)
                .enumerate()
                .map(|(k, (&id, &m))| ViewMember {
                    file_id: id,
                    exemplar: k == 0,
                    match_pct: m,
                    new_name: format!("{name}_{}{}", k + 1, oracle.ext(id)),
                })
                .collect()
        };
        let mut groups = Vec::new();
        for g in order {
            let (name, folder_name, custom) = next_name(&g.name);
            groups.push(ViewGroup {
                id: g.id,
                kind: GroupKind::Group,
                members: members_of(&g.members, &g.matches, &name),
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
                    let (name, folder_name, custom) = next_name(&None);
                    groups.push(ViewGroup {
                        id: SINGLE_ID_BASE + id,
                        kind: GroupKind::Single,
                        members: members_of(&[id], &[100.0], &name),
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
                let (name, folder_name, custom) = next_name(&None);
                groups.push(ViewGroup {
                    id: LONERS_GROUP_ID,
                    kind: GroupKind::Loners,
                    members: members_of(&ids, &matches, &name),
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
            a.undo().unwrap();
        }
        assert!(a.undo().is_err());
        assert_eq!(
            a.view(&Fake).groups,
            start(LonerRule::Own).view(&Fake).groups
        );
        a.redo().unwrap();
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

    fn check_invariants(v: &View, all: usize) {
        let mut seen: HashSet<FileId> = HashSet::new();
        let mut gids: HashSet<GroupId> = HashSet::new();
        let mut names: HashSet<String> = HashSet::new();
        for g in &v.groups {
            assert!(gids.insert(g.id), "group id {} twice", g.id);
            if g.kind == GroupKind::Group {
                assert!(
                    g.members.len() >= 2,
                    "group {} has {}",
                    g.id,
                    g.members.len()
                );
            }
            assert_eq!(g.members.iter().filter(|m| m.exemplar).count(), 1);
            assert!(g.members[0].exemplar);
            for m in &g.members {
                assert!(seen.insert(m.file_id), "file {} twice", m.file_id);
                assert!(
                    names.insert(m.new_name.to_lowercase()),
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
                83..=91 => a.undo(),
                _ => a.redo(),
            };
            let after = a.view(&Fake);
            check_invariants(&after, n as usize);
            if r.is_err() {
                assert_eq!(
                    after, before,
                    "a refused edit changed something at step {step}"
                );
                continue;
            }
            ok_steps += 1;
            if op <= 82 && after.undo_depth > 0 && after != before {
                a.undo().unwrap();
                let mut back = a.view(&Fake);
                back.redo_depth = before.redo_depth;
                back.undo_depth = before.undo_depth;
                assert_eq!(back.groups, before.groups, "undo at step {step}");
                assert_eq!(back, before, "undo at step {step}");
                a.redo().unwrap();
                assert_eq!(a.view(&Fake), after, "redo at step {step}");
            }
        }
        assert!(ok_steps > 600, "only {ok_steps} edits went through");
    }
}
