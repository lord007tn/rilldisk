// SPDX-License-Identifier: AGPL-3.0-only
//! Read-only planning. Estimates never authorize cleanup.
use crate::{
    Candidate, Category, EntryKind, ReclaimReport, Safety, Snapshot,
    cleanup::{self, Guard},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Only the first observed name carries allocation. Require all the others too.
pub fn shared_selection(snapshot: &Snapshot, selected: &HashSet<usize>) -> u64 {
    if selected.is_empty() || !snapshot.summary.complete {
        return 0;
    }
    let covered = |id: u32| {
        let mut parent = snapshot.entries[id as usize].parent_id;
        while let Some(i) = parent {
            if selected.contains(&i) {
                return true;
            }
            parent = snapshot.entries[i].parent_id;
        }
        false
    };
    let mut groups = HashMap::new();
    for &(first, other) in &snapshot.link_pairs {
        let all = groups.entry(first).or_insert_with(|| covered(first));
        *all = *all && covered(other);
    }
    groups
        .into_iter()
        .filter(|(_, all)| *all)
        .filter_map(|(id, _)| snapshot.entries[id as usize].allocated_bytes)
        .fold(0u64, u64::saturating_add)
}

#[derive(Debug, Serialize, Clone)]
pub struct Proposal {
    pub requested_bytes: u64,
    pub estimated_bytes: u64,
    pub shared_selection_bytes: u64,
    pub shortfall_bytes: u64,
    pub complete: bool,
    pub protected_excluded: usize,
    pub entries: Vec<usize>,
}

/// Exclude review items, recent or undated files, partial inventories, and
/// anything whose allocation is unknown. Rank by cost of regeneration first.
pub fn propose(
    snapshot: &Snapshot,
    report: &ReclaimReport,
    requested_bytes: u64,
    idle_days: u64,
    guard: &Guard,
) -> Proposal {
    let mut result = Proposal {
        requested_bytes,
        estimated_bytes: 0,
        shared_selection_bytes: 0,
        shortfall_bytes: requested_bytes,
        complete: report.scan_complete && snapshot.summary.complete,
        protected_excluded: report.protected_excluded,
        entries: Vec::new(),
    };
    if !report.scan_complete || !snapshot.summary.complete || requested_bytes == 0 {
        return result;
    }
    let mut blocked = HashSet::new();
    for c in report
        .candidates
        .iter()
        .filter(|c| c.safety == Safety::Review)
    {
        let mut parent = snapshot.entries[c.entry_id].parent_id;
        while let Some(id) = parent {
            if !blocked.insert(id) {
                break;
            }
            parent = snapshot.entries[id].parent_id;
        }
    }
    let mut eligible = report.clone();
    eligible.retain(|c| {
        !blocked.contains(&c.entry_id)
            && c.idle_days.is_some_and(|d| d >= idle_days)
            && c.allocated_bytes.is_some()
            && c.exclusive_bytes > 0
            && c.safety != Safety::Review
    });
    let allowed: HashSet<_> = cleanup::select_safe(snapshot, &eligible, guard)
        .into_iter()
        .collect();
    let mut candidates: Vec<_> = eligible
        .candidates
        .iter()
        .filter(|c| allowed.contains(&c.entry_id))
        .collect();
    candidates.sort_by_key(|&c| {
        (
            match c.category {
                Category::Temporary | Category::BuildOutput => 0,
                Category::AppCache | Category::PackageCache => 1,
                _ => 2,
            },
            std::cmp::Reverse(c.exclusive_bytes),
            &c.path,
        )
    });
    for c in candidates {
        result.entries.push(c.entry_id);
        result.estimated_bytes = result.estimated_bytes.saturating_add(c.exclusive_bytes);
        if result.estimated_bytes >= requested_bytes {
            break;
        }
    }
    result.shared_selection_bytes =
        shared_selection(snapshot, &result.entries.iter().copied().collect());
    result.shortfall_bytes = requested_bytes.saturating_sub(result.estimated_bytes);
    result
}

#[derive(Debug, Serialize)]
pub struct Workspace<'a> {
    pub worktree: &'a Candidate,
    pub generated: Vec<&'a Candidate>,
    pub generated_exclusive_bytes: u64,
}

/// Keep worktrees intact. Attribute outermost generated folders to their nearest
/// worktree only. This inventory does not establish that a workspace is idle.
pub fn workspaces(report: &ReclaimReport) -> Vec<Workspace<'_>> {
    let by_id: HashMap<_, _> = report.candidates.iter().map(|c| (c.entry_id, c)).collect();
    let mut generated: HashMap<usize, Vec<&Candidate>> = HashMap::new();
    for c in &report.candidates {
        if c.safety == Safety::Review {
            continue;
        }
        if let Some(parent) = c.nested_in.and_then(|id| by_id.get(&id))
            && parent.category == Category::GitWorktree
        {
            generated.entry(parent.entry_id).or_default().push(c);
        }
    }
    report
        .candidates
        .iter()
        .filter(|c| c.category == Category::GitWorktree)
        .map(|worktree| {
            let generated = generated.remove(&worktree.entry_id).unwrap_or_default();
            let generated_exclusive_bytes = generated.iter().map(|c| c.exclusive_bytes).sum();
            Workspace {
                worktree,
                generated,
                generated_exclusive_bytes,
            }
        })
        .collect()
}

/// A small private baseline, intentionally without a file-by-file inventory.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Baseline {
    pub version: u8,
    pub root: String,
    pub started_unix_ms: u64,
    pub complete: bool,
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub folders: BTreeMap<String, u64>,
}

#[derive(Serialize, Debug)]
pub struct Change<'a> {
    pub name: &'a str,
    pub before_bytes: u64,
    pub after_bytes: u64,
}

impl Baseline {
    pub fn capture(s: &Snapshot) -> Result<Self, &'static str> {
        let mut folders = BTreeMap::new();
        for &id in s.children(0) {
            let e = &s.entries[id as usize];
            if e.kind == EntryKind::Directory {
                let name = e.name.to_str().ok_or("Folder name is not Unicode")?;
                folders.insert(name.to_owned(), e.logical_bytes);
            }
        }
        Ok(Self {
            version: 1,
            root: s
                .summary
                .root
                .to_str()
                .ok_or("Root is not Unicode")?
                .to_owned(),
            started_unix_ms: s.summary.started_unix_ms as u64,
            complete: s.summary.complete,
            logical_bytes: s.summary.logical_bytes,
            allocated_bytes: s.summary.allocated_bytes,
            folders,
        })
    }

    pub fn changes<'a>(&'a self, old: &'a Self) -> Result<Vec<Change<'a>>, &'static str> {
        if old.version != self.version || old.root != self.root {
            return Err("Choose a matching root and baseline format");
        }
        if !old.complete || !self.complete {
            return Err("Cannot compare incomplete scans");
        }
        if old.started_unix_ms > self.started_unix_ms {
            return Err("The baseline is newer than this scan");
        }
        let mut rows = Vec::new();
        for (name, &after_bytes) in &self.folders {
            let before_bytes = old.folders.get(name).copied().unwrap_or(0);
            if before_bytes != after_bytes {
                rows.push(Change {
                    name,
                    before_bytes,
                    after_bytes,
                });
            }
        }
        for (name, &before_bytes) in &old.folders {
            if !self.folders.contains_key(name) && before_bytes > 0 {
                rows.push(Change {
                    name,
                    before_bytes,
                    after_bytes: 0,
                });
            }
        }
        rows.sort_by_key(|c| std::cmp::Reverse(c.before_bytes.abs_diff(c.after_bytes)));
        Ok(rows)
    }
}

/// Metadata matches are leads for manual review, never deletion candidates.
pub fn possible_duplicates(snapshot: &Snapshot, min_bytes: u64) -> Vec<Vec<usize>> {
    let mut matches = HashMap::new();
    for e in &snapshot.entries {
        if e.kind == EntryKind::File
            && !e.multiple_links
            && e.logical_bytes >= min_bytes
            && e.logical_bytes > 0
        {
            matches
                .entry((e.name.as_ref(), e.logical_bytes))
                .or_insert_with(Vec::new)
                .push(e.id);
        }
    }
    let mut groups: Vec<_> = matches.into_values().filter(|ids| ids.len() > 1).collect();
    groups.sort_by_key(|ids| {
        (
            std::cmp::Reverse(snapshot.entries[ids[0]].logical_bytes),
            ids[0],
        )
    });
    groups
}
