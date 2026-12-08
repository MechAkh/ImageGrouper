//! Grouping: complete-linkage clustering over the sparse near-pair list,
//! the split of a group in two, the exemplar of a group, and the nearest
//! group of an image that matches nothing.
//!
//! Complete linkage: the similarity of two clusters is the *lowest*
//! similarity of any pair across them. Clusters merge greedily from the most
//! similar pair down, until no two clusters reach the threshold. The probe
//! (`docs\DESIGN.md`, section 6) measured it better than the Python
//! app's average linkage on held-out data, and like it, it cannot chain: a
//! ladder of images, each close to the next, does not collapse into one
//! group. With complete linkage a pair below the threshold forbids a merge,
//! so the sparse pair list is exact: two clusters may merge only when every
//! cross pair is in the list.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::FileId;
use crate::arrange::{Attacher, Description, Oracle, Splitter};
use crate::files::FileTable;
use crate::search::pairs_within;
use crate::vector::{DIM, Store, dot, min_cosine, one_decimal, similarity_pct};

/// The result of grouping at one similarity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grouping {
    /// Clusters of 2 or more, each with its exemplar first, then the others
    /// by match (descending), then by id. Ordered by their lowest id.
    pub clusters: Vec<Vec<FileId>>,
    /// Ids in no cluster, ascending.
    pub loners: Vec<FileId>,
    /// The pair search hit its cap (see [`crate::search::Pairs::capped`]).
    pub capped: bool,
}

/// Searches and clusters the whole store at `similarity` percent.
pub fn group(store: &Store, similarity: f64) -> Grouping {
    let pairs = pairs_within(store, min_cosine(similarity));
    let clusters = complete_linkage(store.len(), &pairs.pairs);
    let mut out = Grouping {
        capped: pairs.capped,
        ..Grouping::default()
    };
    for c in clusters {
        if c.len() == 1 {
            out.loners.push(c[0]);
        } else {
            out.clusters.push(order_members(store, &c));
        }
    }
    out.loners.sort_unstable();
    out
}

/// [`group`] over the files `ids` of `store` only (the files that are not
/// written): the other vectors take no part in the search or the linkage.
/// Ids in the result are those of `store`.
pub fn group_subset(store: &Store, ids: &[FileId], similarity: f64) -> Grouping {
    if ids.len() == store.len() && ids.iter().enumerate().all(|(k, &id)| id as usize == k) {
        return group(store, similarity);
    }
    let mut sub = Store::with_capacity(ids.len());
    for &id in ids {
        sub.push(store.get(id as usize));
    }
    let g = group(&sub, similarity);
    let map = |k: FileId| ids[k as usize];
    let mut out = Grouping {
        clusters: g
            .clusters
            .into_iter()
            .map(|c| c.into_iter().map(map).collect())
            .collect(),
        loners: g.loners.into_iter().map(map).collect(),
        capped: g.capped,
    };
    out.loners.sort_unstable();
    out
}

/// The members with the exemplar first, then by match descending, then id.
pub fn order_members(store: &Store, members: &[FileId]) -> Vec<FileId> {
    let d = describe(store, members);
    let mut rest: Vec<(FileId, f64)> = d
        .matches
        .iter()
        .copied()
        .filter(|(id, _)| *id != d.exemplar)
        .collect();
    rest.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    std::iter::once(d.exemplar)
        .chain(rest.into_iter().map(|r| r.0))
        .collect()
}

#[derive(Clone, Copy, Debug)]
struct Cand {
    cos: f32,
    a: u32,
    b: u32,
    va: u32,
    vb: u32,
}

impl PartialEq for Cand {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Cand {}
impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Cand {
    /// The heap pops the greatest: the highest cosine, then the lower pair
    /// of representatives (each cluster is represented by its lowest id).
    fn cmp(&self, o: &Self) -> Ordering {
        self.cos
            .total_cmp(&o.cos)
            .then(o.a.cmp(&self.a))
            .then(o.b.cmp(&self.b))
            .then(o.va.cmp(&self.va))
            .then(o.vb.cmp(&self.vb))
    }
}

/// A hasher for `u32` keys (one multiply): the linkage maps are hot, and the
/// keys are file ids, not input from outside.
#[derive(Default, Clone, Copy)]
struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 =
                (self.0.rotate_left(5) ^ u64::from(*b)).wrapping_mul(0x51_7C_C1_B7_27_22_0A_95);
        }
    }
    fn write_u32(&mut self, i: u32) {
        self.0 = (u64::from(i) ^ 0x9E37_79B9).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type IdMap = HashMap<u32, f32, std::hash::BuildHasherDefault<IdHasher>>;

/// Complete linkage over `n` items and their pairs `(i, j, cos)` (each pair
/// at most once; every pair not listed counts as below the threshold).
/// Returns every cluster (singletons included), each sorted, ordered by
/// their lowest id. Deterministic: ties go to the lower pair of (lowest
/// member, lowest member), and the input order of `pairs` does not matter.
pub fn complete_linkage(n: usize, pairs: &[(u32, u32, f32)]) -> Vec<Vec<FileId>> {
    let mut links: Vec<IdMap> = vec![IdMap::default(); n];
    let mut heap: BinaryHeap<Cand> = BinaryHeap::with_capacity(pairs.len());
    for &(i, j, c) in pairs {
        if i == j {
            continue;
        }
        let (a, b) = (i.min(j), i.max(j));
        links[a as usize].insert(b, c);
        links[b as usize].insert(a, c);
        heap.push(Cand {
            cos: c,
            a,
            b,
            va: 0,
            vb: 0,
        });
    }
    let mut version = vec![0u32; n];
    let mut alive = vec![true; n];
    let mut members: Vec<Vec<u32>> = (0..n as u32).map(|i| vec![i]).collect();

    while let Some(c) = heap.pop() {
        let (a, b) = (c.a as usize, c.b as usize);
        if !alive[a] || !alive[b] || version[a] != c.va || version[b] != c.vb {
            continue;
        }
        // Merge b into a (a < b, so a stays the lowest id of the union).
        let la = std::mem::take(&mut links[a]);
        let lb = std::mem::take(&mut links[b]);
        let mut merged = IdMap::default();
        for (&k, &ca) in &la {
            if k as usize == b {
                continue;
            }
            if let Some(&cb) = lb.get(&k) {
                merged.insert(k, ca.min(cb));
            }
        }
        for k in la.keys().chain(lb.keys()) {
            let k = *k as usize;
            if k != a && k != b {
                links[k].remove(&(a as u32));
                links[k].remove(&(b as u32));
            }
        }
        alive[b] = false;
        version[a] += 1;
        let moved = std::mem::take(&mut members[b]);
        members[a].extend(moved);
        for (&k, &v) in &merged {
            links[k as usize].insert(a as u32, v);
            let (x, y) = (a.min(k as usize), a.max(k as usize));
            heap.push(Cand {
                cos: v,
                a: x as u32,
                b: y as u32,
                va: version[x],
                vb: version[y],
            });
        }
        links[a] = merged;
    }
    let mut out: Vec<Vec<u32>> = (0..n)
        .filter(|&i| alive[i])
        .map(|i| {
            let mut m = std::mem::take(&mut members[i]);
            m.sort_unstable();
            m
        })
        .collect();
    out.sort_unstable_by_key(|m| m[0]);
    out
}

/// Above this many members, [`split_two`] clusters a sample (see there).
pub const SPLIT_DENSE_MAX: usize = 4_000;

/// Splits `members` in two: complete linkage on the members alone with no
/// threshold; the halves are the two clusters of the last merge. Each half
/// is sorted and non-empty for 2 or more members; the half with the lowest
/// id comes first. Deterministic.
///
/// A group of more than [`SPLIT_DENSE_MAX`] members would need a dense
/// matrix of more than 64 MB: then an evenly spaced sample of
/// `SPLIT_DENSE_MAX` members is split, and every other member joins the
/// half whose mean direction it is nearer (ties: the first half).
pub fn split_two(store: &Store, members: &[FileId]) -> (Vec<FileId>, Vec<FileId>) {
    let mut ids: Vec<FileId> = members.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return (ids, Vec::new());
    }
    if ids.len() <= SPLIT_DENSE_MAX {
        return split_dense(store, &ids);
    }
    let step = ids.len() as f64 / SPLIT_DENSE_MAX as f64;
    let sample: Vec<FileId> = (0..SPLIT_DENSE_MAX)
        .map(|k| ids[(k as f64 * step) as usize])
        .collect();
    let (a, b) = split_dense(store, &sample);
    let ma = mean_direction(store, &a);
    let mb = mean_direction(store, &b);
    let in_a: std::collections::HashSet<FileId> = a.iter().copied().collect();
    let in_b: std::collections::HashSet<FileId> = b.iter().copied().collect();
    let (mut ra, mut rb) = (a.clone(), b.clone());
    for &id in &ids {
        if in_a.contains(&id) || in_b.contains(&id) {
            continue;
        }
        let v = store.get(id as usize);
        if dot(v, &ma) >= dot(v, &mb) {
            ra.push(id);
        } else {
            rb.push(id);
        }
    }
    ra.sort_unstable();
    rb.sort_unstable();
    if ra[0] < rb[0] { (ra, rb) } else { (rb, ra) }
}

/// Complete linkage by the nearest-neighbour chain on a dense matrix, run
/// until two clusters are left. Complete linkage is reducible, so the
/// chain builds the same tree as the greedy order, and the two clusters
/// left are the two children of its root.
fn split_dense(store: &Store, ids: &[FileId]) -> (Vec<FileId>, Vec<FileId>) {
    let m = ids.len();
    let mut sim = vec![0f32; m * m];
    for i in 0..m {
        for j in i + 1..m {
            let c = store.cos(ids[i] as usize, ids[j] as usize);
            sim[i * m + j] = c;
            sim[j * m + i] = c;
        }
    }
    let mut active = vec![true; m];
    let mut count = m;
    let mut groups: Vec<Vec<FileId>> = ids.iter().map(|&i| vec![i]).collect();
    let mut chain: Vec<usize> = Vec::new();
    while count > 2 {
        if chain.is_empty() {
            chain.push(active.iter().position(|a| *a).unwrap_or(0));
        }
        let top = *chain.last().unwrap_or(&0);
        let prev = chain.len().checked_sub(2).map(|p| chain[p]);
        let mut best: Option<(usize, f32)> = None;
        for k in 0..m {
            if !active[k] || k == top {
                continue;
            }
            let s = sim[top * m + k];
            if best.is_none_or(|(_, bs)| s > bs) {
                best = Some((k, s));
            }
        }
        let Some((mut k, bs)) = best else { break };
        if let Some(p) = prev
            && sim[top * m + p] == bs
        {
            k = p;
        }
        if Some(k) == prev {
            chain.pop();
            chain.pop();
            let (keep, gone) = (top.min(k), top.max(k));
            for x in 0..m {
                if active[x] && x != keep && x != gone {
                    let v = sim[keep * m + x].min(sim[gone * m + x]);
                    sim[keep * m + x] = v;
                    sim[x * m + keep] = v;
                }
            }
            active[gone] = false;
            let moved = std::mem::take(&mut groups[gone]);
            groups[keep].extend(moved);
            count -= 1;
        } else {
            chain.push(k);
        }
    }
    let mut left: Vec<Vec<FileId>> = (0..m)
        .filter(|&i| active[i])
        .map(|i| {
            let mut g = std::mem::take(&mut groups[i]);
            g.sort_unstable();
            g
        })
        .collect();
    left.sort_unstable_by_key(|g| g[0]);
    let b = left.pop().unwrap_or_default();
    let a = left.pop().unwrap_or_default();
    (a, b)
}

/// The unit mean direction of the members, computed in f64.
pub fn mean_direction(store: &Store, members: &[FileId]) -> Vec<f32> {
    let mut sum = [0f64; DIM];
    for &id in members {
        for (s, v) in sum.iter_mut().zip(store.get(id as usize)) {
            *s += f64::from(*v);
        }
    }
    let norm = sum.iter().map(|x| x * x).sum::<f64>().sqrt();
    sum.iter()
        .map(|x| if norm > 0.0 { (x / norm) as f32 } else { 0.0 })
        .collect()
}

/// The exemplar, the matches and the cohesion of a group.
///
/// The exemplar is the member nearest the mean, computed in f64 and
/// compared after rounding to 1e-9. In a two-image group both members are
/// equidistant from the mean mathematically, and in f32 the two distances
/// differ by an ulp: enough to let float noise, not the images, decide
/// which file becomes `<n>_1`. Ties go to the lowest id. A member's match
/// is its similarity to the exemplar in percent, one decimal (the
/// exemplar: 100); the cohesion is the mean match of the other members
/// (a single: 100).
pub fn describe(store: &Store, members: &[FileId]) -> Description {
    if members.is_empty() {
        return Description::default();
    }
    if members.len() == 1 {
        return Description {
            exemplar: members[0],
            matches: vec![(members[0], 100.0)],
            cohesion: 100.0,
        };
    }
    let mut mean = [0f64; DIM];
    for &id in members {
        for (s, v) in mean.iter_mut().zip(store.get(id as usize)) {
            *s += f64::from(*v);
        }
    }
    let n = members.len() as f64;
    for s in &mut mean {
        *s /= n;
    }
    let mut best: Option<(i64, FileId)> = None;
    for &id in members {
        let spread: f64 = store
            .get(id as usize)
            .iter()
            .zip(&mean)
            .map(|(v, m)| (f64::from(*v) - m).powi(2))
            .sum();
        let key = ((spread * 1e9).round() as i64, id);
        if best.is_none_or(|b| key < b) {
            best = Some(key);
        }
    }
    let exemplar = best.map_or(members[0], |b| b.1);
    let mut matches = Vec::with_capacity(members.len());
    let mut sum = 0.0;
    for &id in members {
        let m = if id == exemplar {
            100.0
        } else {
            let s = one_decimal(store.similarity(exemplar as usize, id as usize));
            sum += s;
            s
        };
        matches.push((id, m));
    }
    Description {
        exemplar,
        matches,
        cohesion: one_decimal(sum / (n - 1.0)),
    }
}

/// The mean directions of a set of groups, for [`GroupMeans::nearest`].
pub struct GroupMeans {
    means: Vec<Vec<f32>>,
}

impl GroupMeans {
    /// The mean direction of each group (taken now: attaching loners later
    /// does not move them).
    pub fn new(store: &Store, groups: &[&[FileId]]) -> GroupMeans {
        GroupMeans {
            means: groups.iter().map(|g| mean_direction(store, g)).collect(),
        }
    }

    /// The group whose mean direction is the most similar to `id`, and that
    /// similarity in percent. Ties go to the lower group index. `None` when
    /// there are no groups.
    pub fn nearest(&self, store: &Store, id: FileId) -> Option<(usize, f64)> {
        let v = store.get(id as usize);
        let mut best: Option<(usize, f32)> = None;
        for (g, m) in self.means.iter().enumerate() {
            let c = dot(v, m);
            if best.is_none_or(|(_, bc)| c > bc) {
                best = Some((g, c));
            }
        }
        best.map(|(g, c)| (g, similarity_pct(f64::from(c))))
    }
}

/// The nearest group of one loner (see [`GroupMeans::nearest`]).
pub fn nearest_group(store: &Store, loner: FileId, groups: &[&[FileId]]) -> Option<(usize, f64)> {
    GroupMeans::new(store, groups).nearest(store, loner)
}

/// `attach_loners`: each loner joins its nearest group when the similarity
/// is at least `min_pct` (the app passes `similarity − 10`). The means are
/// those before any loner is attached. Returns `(loner, group index)` in
/// the order of `loners`.
pub fn attach(
    store: &Store,
    loners: &[FileId],
    groups: &[&[FileId]],
    min_pct: f64,
) -> Vec<(FileId, usize)> {
    let means = GroupMeans::new(store, groups);
    loners
        .iter()
        .filter_map(|&l| match means.nearest(store, l) {
            Some((g, s)) if s >= min_pct => Some((l, g)),
            _ => None,
        })
        .collect()
}

/// The engine behind an arrangement: describes groups from the vectors,
/// orders by path and splits with [`split_two`].
pub struct EngineOracle<'a> {
    /// The vectors.
    pub store: &'a Store,
    /// The file table (paths and extensions).
    pub files: &'a FileTable,
}

impl Oracle for EngineOracle<'_> {
    fn describe(&self, members: &[FileId]) -> Description {
        describe(self.store, members)
    }

    fn path_key(&self, id: FileId) -> String {
        self.files.path_key(id)
    }

    fn ext(&self, id: FileId) -> String {
        self.files.ext(id)
    }
}

impl Splitter for EngineOracle<'_> {
    fn split(&self, members: &[FileId]) -> (Vec<FileId>, Vec<FileId>) {
        split_two(self.store, members)
    }
}

/// [`attach`] as an [`Attacher`] with the minimum similarity in percent.
pub struct EngineAttacher<'a> {
    /// The vectors.
    pub store: &'a Store,
    /// The least similarity to join a group.
    pub min_pct: f64,
}

impl Attacher for EngineAttacher<'_> {
    fn attach(&self, loners: &[FileId], groups: &[&[FileId]]) -> Vec<(FileId, usize)> {
        attach(self.store, loners, groups, self.min_pct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Rng, planted, random_store};

    /// Textbook complete linkage on a dense matrix, O(n³): repeatedly merge
    /// the two clusters whose lowest cross similarity is the highest, while
    /// it reaches `min_cos`; ties to the lower pair of lowest members.
    fn reference(store: &Store, min_cos: f64) -> Vec<Vec<u32>> {
        let n = store.len();
        let mut clusters: Vec<Vec<u32>> = (0..n as u32).map(|i| vec![i]).collect();
        loop {
            let mut best: Option<(f32, u32, u32, usize, usize)> = None;
            for x in 0..clusters.len() {
                for y in x + 1..clusters.len() {
                    let mut low = f32::INFINITY;
                    for &a in &clusters[x] {
                        for &b in &clusters[y] {
                            low = low.min(store.cos(a as usize, b as usize));
                        }
                    }
                    if f64::from(low) < min_cos {
                        continue;
                    }
                    let (ma, mb) = (clusters[x][0], clusters[y][0]);
                    let (ka, kb) = (ma.min(mb), ma.max(mb));
                    let better = match best {
                        None => true,
                        Some((bc, ba, bb, _, _)) => low > bc || (low == bc && (ka, kb) < (ba, bb)),
                    };
                    if better {
                        best = Some((low, ka, kb, x, y));
                    }
                }
            }
            let Some((_, _, _, x, y)) = best else { break };
            let moved = clusters.remove(y);
            clusters[x].extend(moved);
            clusters[x].sort_unstable();
        }
        clusters.sort_unstable_by_key(|c| c[0]);
        clusters
    }

    /// The safety net for the heap-driven sparse clustering: it reproduces
    /// textbook complete linkage exactly, on planted clusters, many seeds,
    /// thresholds across the slider. The guard: the fixtures really made
    /// clusters of 2 or more (and not just one big one).
    #[test]
    fn test_complete_linkage_matches_textbook() {
        let mut multi = 0;
        let mut merges = 0;
        for seed in 0..24u64 {
            let n = 30 + (seed as usize % 4) * 9;
            let (store, _) = planted(n, 6, 0.45, seed);
            for pct in [30.0, 45.0, 60.0, 75.0, 90.0] {
                let min = min_cosine(pct);
                let pairs = pairs_within(&store, min);
                let got = complete_linkage(n, &pairs.pairs);
                let want = reference(&store, min);
                assert_eq!(got, want, "seed {seed} at {pct}%");
                let big = got.iter().filter(|c| c.len() > 1).count();
                if big >= 2 {
                    multi += 1;
                }
                merges += n - got.len();
            }
        }
        assert!(multi > 30, "only {multi} cases produced several clusters");
        assert!(merges > 500, "only {merges} merges exercised");
    }

    #[test]
    fn linkage_does_not_depend_on_pair_order_or_threads() {
        let (store, _) = planted(200, 10, 0.4, 3);
        let p = pairs_within(&store, min_cosine(55.0)).pairs;
        let mut shuffled = p.clone();
        let mut rng = Rng::new(1);
        for i in (1..shuffled.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            shuffled.swap(i, j);
        }
        // Also flip the orientation of some pairs.
        for x in shuffled.iter_mut().step_by(3) {
            *x = (x.1, x.0, x.2);
        }
        let a = complete_linkage(200, &p);
        assert_eq!(a, complete_linkage(200, &shuffled));
        let g1 = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| group(&store, 55.0));
        let g5 = rayon::ThreadPoolBuilder::new()
            .num_threads(5)
            .build()
            .unwrap()
            .install(|| group(&store, 55.0));
        assert_eq!(g1, g5);
        assert!(!g1.clusters.is_empty());
    }

    /// A ladder of images, each close to the next but the ends far apart.
    /// Single linkage (union-find over the near pairs) would swallow the
    /// whole ladder; complete linkage must not, and every group it makes is
    /// a contiguous run of the ladder.
    #[test]
    fn test_complete_linkage_refuses_to_chain() {
        let n = 12;
        let mut store = Store::new();
        for k in 0..n {
            let mut v = [0f32; DIM];
            let a = k as f64 * 0.20;
            v[0] = a.cos() as f32;
            v[1] = a.sin() as f32;
            store.push(&v);
        }
        let step = store.similarity(0, 1);
        let g = group(&store, step - 1.0);
        let mut all: Vec<Vec<u32>> = g.clusters.clone();
        all.extend(g.loners.iter().map(|l| vec![*l]));
        assert!(all.len() > 1, "the ladder chained into a single group");
        assert!(all.iter().all(|c| c.len() < n));
        for c in &all {
            let mut s = c.clone();
            s.sort_unstable();
            assert_eq!(s, (s[0]..s[0] + s.len() as u32).collect::<Vec<_>>());
        }
    }

    #[test]
    fn looser_similarity_never_makes_more_groups() {
        let (store, _) = planted(300, 12, 0.4, 21);
        let counts: Vec<usize> = [95.0, 85.0, 75.0, 65.0, 55.0, 45.0]
            .iter()
            .map(|p| {
                let g = group(&store, *p);
                g.clusters.len() + g.loners.len()
            })
            .collect();
        assert!(counts.windows(2).all(|w| w[1] <= w[0]), "{counts:?}");
    }

    #[test]
    fn group_orders_exemplar_first_and_finds_the_planted_clusters() {
        // Spread 1.2: centres about 16% alike, members about 95%.
        let (store, labels) = planted(120, 4, 1.2, 5);
        let g = group(&store, 50.0);
        assert_eq!(g.clusters.len(), 4, "one group per planted cluster");
        let mut seen = 0;
        for c in &g.clusters {
            let d = describe(&store, c);
            assert_eq!(c[0], d.exemplar);
            let m: HashMap<u32, f64> = d.matches.iter().copied().collect();
            assert!(c[1..].windows(2).all(|w| m[&w[0]] >= m[&w[1]]));
            // Planted clusters are well apart: a group stays inside one.
            assert!(
                c.iter()
                    .all(|i| labels[*i as usize] == labels[c[0] as usize])
            );
            seen += c.len();
        }
        assert_eq!(seen + g.loners.len(), 120);
    }

    #[test]
    fn split_two_is_the_last_merge() {
        for seed in 0..10u64 {
            let (store, _) = planted(40, 2, 0.6, 100 + seed);
            let ids: Vec<u32> = (0..40).collect();
            let (a, b) = split_two(&store, &ids);
            assert!(!a.is_empty() && !b.is_empty());
            assert_eq!(a.len() + b.len(), 40);
            assert!(a[0] < b[0]);
            // The reference with no threshold, stopped at two clusters, is
            // the root of the same tree: the greedy order with the lowest
            // cross similarity merged last.
            let mut clusters = reference_until(&store, &ids, 2);
            clusters.sort_unstable_by_key(|c| c[0]);
            assert_eq!(vec![a.clone(), b.clone()], clusters, "seed {seed}");
            assert_eq!(split_two(&store, &ids), (a, b), "deterministic");
        }
        let s = random_store(3, 1);
        let (a, b) = split_two(&s, &[2, 0]);
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_eq!(split_two(&s, &[1]), (vec![1], vec![]));
    }

    /// Greedy complete linkage on `ids` with no threshold until `k` remain.
    fn reference_until(store: &Store, ids: &[u32], k: usize) -> Vec<Vec<u32>> {
        let mut clusters: Vec<Vec<u32>> = ids.iter().map(|&i| vec![i]).collect();
        while clusters.len() > k {
            let mut best: Option<(f32, usize, usize)> = None;
            for x in 0..clusters.len() {
                for y in x + 1..clusters.len() {
                    let mut low = f32::INFINITY;
                    for &a in &clusters[x] {
                        for &b in &clusters[y] {
                            low = low.min(store.cos(a as usize, b as usize));
                        }
                    }
                    if best.is_none_or(|(bc, _, _)| low > bc) {
                        best = Some((low, x, y));
                    }
                }
            }
            let (_, x, y) = best.unwrap();
            let moved = clusters.remove(y);
            clusters[x].extend(moved);
            clusters[x].sort_unstable();
        }
        clusters
    }

    #[test]
    fn split_of_a_large_group_uses_a_sample() {
        let (store, _) = planted(SPLIT_DENSE_MAX + 300, 2, 0.6, 7);
        let ids: Vec<u32> = (0..store.len() as u32).collect();
        let (a, b) = split_two(&store, &ids);
        assert!(!a.is_empty() && !b.is_empty());
        assert_eq!(a.len() + b.len(), ids.len());
    }

    #[test]
    fn describe_picks_the_member_nearest_the_mean() {
        let mut s = Store::new();
        let mut v = [0f32; DIM];
        // Three on a fan: the middle one is nearest the mean.
        for a in [0.0f64, 0.3, 0.6] {
            v[0] = a.cos() as f32;
            v[1] = a.sin() as f32;
            s.push(&v);
        }
        let d = describe(&s, &[2, 0, 1]);
        assert_eq!(d.exemplar, 1);
        let m: HashMap<u32, f64> = d.matches.iter().copied().collect();
        assert_eq!(m[&1], 100.0);
        assert_eq!(m[&0], m[&2]);
        assert_eq!(d.cohesion, m[&0]);
        assert_eq!(m[&0], one_decimal(m[&0]));
        // A pair: both are equidistant; the lowest id wins, in any order.
        assert_eq!(describe(&s, &[2, 0]).exemplar, 0);
        assert_eq!(describe(&s, &[0, 2]).exemplar, 0);
        assert_eq!(describe(&s, &[2]).cohesion, 100.0);
    }

    #[test]
    fn nearest_group_and_attach() {
        let mut s = Store::new();
        let mut v = [0f32; DIM];
        for (x, y) in [
            (1.0, 0.0),
            (0.99, 0.1),
            (0.0, 1.0),
            (0.1, 0.99),
            (0.7, 0.7),
            (-1.0, 0.0),
        ] {
            v[0] = x;
            v[1] = y;
            s.push(&v);
        }
        let g0: &[u32] = &[0, 1];
        let g1: &[u32] = &[2, 3];
        let (g, sim) = nearest_group(&s, 4, &[g0, g1]).unwrap();
        assert_eq!(g, 0, "a tie goes to the lower group");
        assert!(sim > 50.0 && sim < 100.0);
        assert!(nearest_group(&s, 4, &[]).is_none());
        let got = attach(&s, &[4, 5], &[g0, g1], 50.0);
        assert_eq!(got, vec![(4, 0)]);
    }

    /// Benchmark (release): regroup (search, clustering, exemplars) of 5,000
    /// and 20,000 planted vectors at similarity 50. Targets: < 0.5 s and
    /// < 5 s. `cargo test -p igcore --release -- --ignored --nocapture bench_regroup`
    #[test]
    #[ignore]
    fn bench_regroup() {
        // Real-like: unrelated pairs near cosine 0.32, one album near 0.83
        // (the measured statistics), albums of about 20. Then a stress case:
        // every vector about 76% alike, so the pair cap hits (no target).
        for (n, centres, spread, member, label) in [
            (5_000usize, 250usize, 1.46, 0.8, "real-like"),
            (20_000, 1_000, 1.46, 0.8, "real-like"),
            (5_000, 250, 0.45, 0.1125, "stress, capped"),
        ] {
            let (store, _) = crate::testutil::planted_with(n, centres, spread, member, 13);
            let t = std::time::Instant::now();
            let g = group(&store, 50.0);
            let total = t.elapsed().as_secs_f64();
            let t2 = std::time::Instant::now();
            let p = pairs_within(&store, min_cosine(50.0));
            let search = t2.elapsed().as_secs_f64();
            println!(
                "bench_regroup ({label}): {n} vectors at 50%: {:.3} s ({} pairs, search alone {:.3} s), {} groups, {} loners",
                total,
                p.pairs.len(),
                search,
                g.clusters.len(),
                g.loners.len()
            );
        }
    }
}
