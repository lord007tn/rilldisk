// SPDX-License-Identifier: AGPL-3.0-only
use rilldisk_core::{
    ScanOptions,
    cleanup::Guard,
    find_reclaimable,
    insights::{self, Baseline},
    scan,
};
use std::{fs, path::Path, sync::Arc};

fn snapshot(path: &Path) -> rilldisk_core::Snapshot {
    scan(path, ScanOptions::default(), Arc::default()).unwrap()
}

#[test]
fn credit_shared_files_once_only_when_every_observed_link_is_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for folder in ["a", "b", "c"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    fs::write(root.join("a/lib"), vec![3; 32768]).unwrap();
    for name in ["b/lib", "c/lib"] {
        fs::hard_link(root.join("a/lib"), root.join(name)).unwrap();
    }
    let mut s = snapshot(root);
    let mut ids: std::collections::HashSet<_> =
        s.children(0).iter().map(|&id| id as usize).collect();
    let expected = s.summary.allocated_bytes.unwrap();
    let filter = rilldisk_core::search::Filter::parse("size:>20KB folder:b lib", 0);
    assert_eq!(
        s.entries
            .iter()
            .filter(|e| filter.matches(&s, e.id) && s.path(e.id).ends_with("b/lib"))
            .count(),
        1
    );
    assert!(expected > 0);
    assert_eq!(insights::shared_selection(&s, &ids), expected);
    assert!(insights::possible_duplicates(&s, 1).is_empty());
    let first = *ids.iter().next().unwrap();
    ids.remove(&first);
    assert_eq!(insights::shared_selection(&s, &ids), 0);
    ids.insert(first);
    s.summary.complete = false;
    assert_eq!(insights::shared_selection(&s, &ids), 0);
}

#[test]
fn limit_the_plan_to_idle_generated_folders_and_keep_the_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("wt/target")).unwrap();
    fs::write(root.join("wt/.git"), "gitdir: elsewhere").unwrap();
    fs::write(root.join("wt/Cargo.toml"), "[package]").unwrap();
    fs::write(root.join("wt/target/demo"), vec![7; 65536]).unwrap();
    let s = snapshot(root);
    let mut report = find_reclaimable(&s, s.summary.started_unix_ms as u64 + 90 * 86_400_000);
    let workspaces = insights::workspaces(&report);
    assert_eq!(workspaces.len(), 1);
    let row = &workspaces[0];
    assert_eq!(row.generated.len(), 1);
    assert!(row.generated[0].path.ends_with("wt/target"));
    let mut guard = Guard::built_in();
    let plan = insights::propose(&s, &report, 1, 14, &guard);
    assert_eq!(plan.entries, vec![row.generated[0].entry_id]);
    assert_eq!(plan.shortfall_bytes, 0);
    assert_eq!(plan.estimated_bytes, row.generated_exclusive_bytes);
    assert!(
        insights::propose(&s, &report, 1, 100, &guard)
            .entries
            .is_empty()
    );
    guard.protect_tree(&row.worktree.path, "test");
    assert!(
        insights::propose(&s, &report, 1, 14, &guard)
            .entries
            .is_empty()
    );
    report.scan_complete = false;
    assert_eq!(
        insights::propose(&s, &report, 123, 0, &Guard::built_in()).shortfall_bytes,
        123
    );
}

#[test]
fn growth_includes_added_and_removed_folders_and_rejects_incompatible_scans() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("gone")).unwrap();
    fs::write(root.join("gone/test"), [0; 100]).unwrap();
    let old = Baseline::capture(&snapshot(root)).unwrap();
    fs::rename(root.join("gone"), root.join("new")).unwrap();
    fs::write(root.join("new/test"), [1; 120]).unwrap();
    let mut new = Baseline::capture(&snapshot(root)).unwrap();
    let rows = new.changes(&old).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].name, rows[0].after_bytes), ("new", 120));
    assert_eq!((rows[1].name, rows[1].before_bytes), ("gone", 100));
    new.complete = false;
    assert!(new.changes(&old).is_err());
    new.complete = true;
    new.root.push('x');
    assert!(new.changes(&old).is_err());
}

#[test]
fn search_limits_keep_the_largest_files_in_order() {
    let temp = tempfile::tempdir().unwrap();
    for n in [5, 3, 4, 8, 2] {
        fs::write(temp.path().join(format!("file-{n}.mp4")), vec![0; n]).unwrap();
    }
    let s = snapshot(temp.path());
    let filter = rilldisk_core::search::Filter::parse("type:video size:>2", 0);
    let (count, ids) = filter.largest(&s, 2);
    assert_eq!(count, 4);
    assert_eq!(
        ids.iter()
            .map(|&i| s.entries[i].logical_bytes)
            .collect::<Vec<_>>(),
        [8, 5]
    );
}
