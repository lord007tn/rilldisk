// SPDX-License-Identifier: AGPL-3.0-only
use anyhow::{Context, Result, ensure};
use rilldisk_core::{
    Category, ReclaimReport, Snapshot,
    cleanup::Guard,
    comparison::open_regular,
    insights::{self, Baseline},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn read_local(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    open_regular(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "Input exceeds {limit} bytes");
    Ok(data)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Owner {
    workspace: PathBuf,
    client: String,
}

/// Read only explicit activity exports. Don't resolve paths supplied in JSON.
pub fn owners(
    path: Option<&Path>,
    report: &mut ReclaimReport,
    mut guard: Option<&mut Guard>,
) -> Result<Option<Value>> {
    let Some(path) = path else { return Ok(None) };
    let owners: Vec<Owner> = serde_json::from_slice(&read_local(path, 1 << 20)?)?;
    ensure!(owners.len() <= 2048, "Too many ownership declarations");
    let mut found = Vec::new();
    let declarations = owners.len();
    for owner in owners {
        ensure!(
            owner.workspace.is_absolute()
                && !owner
                    .workspace
                    .components()
                    .any(|p| p == std::path::Component::ParentDir),
            "Use absolute workspace roots without parent traversal"
        );
        ensure!(
            !owner.client.trim().is_empty()
                && owner.client.len() <= 100
                && !owner.client.chars().any(char::is_control),
            "Invalid client name"
        );
        let root = rilldisk_core::simplify(owner.workspace);
        let matches = |p: &Path| {
            #[cfg(windows)]
            let (p, root) = (
                PathBuf::from(p.to_string_lossy().to_lowercase()),
                PathBuf::from(root.to_string_lossy().to_lowercase()),
            );
            p.starts_with(&root) || root.starts_with(p)
        };
        for c in &mut report.candidates {
            if !matches(&c.path) {
                continue;
            }
            if let Some(g) = guard.as_deref_mut() {
                g.protect_tree(&c.path, "an active workspace");
            }
            c.suggested_action = format!("Keep this folder. In use by {}.", owner.client);
            if let Some(git) = &mut c.git {
                git.next_step = rilldisk_core::git::NextStep::Keep;
                git.suggested_action.clone_from(&c.suggested_action);
            }
            if c.category == Category::GitWorktree {
                found.push(json!({"entry_id":c.entry_id,"client":owner.client}));
            }
        }
    }
    Ok(Some(json!({"declarations":declarations,"worktrees":found})))
}

#[derive(Serialize, Deserialize)]
struct Record {
    scan: Baseline,
    budget: Option<u64>,
}

pub fn record(
    s: &Snapshot,
    store: &Path,
    budget: Option<u64>,
    window: usize,
) -> Result<(Value, bool)> {
    let scan = Baseline::capture(s).map_err(anyhow::Error::msg)?;
    ensure!(scan.complete, "Cannot record a partial scan");
    let store = rilldisk_core::simplify(store.canonicalize()?);
    ensure!(
        store.is_dir() && !store.starts_with(&s.summary.root),
        "Choose an existing private directory outside the scanned folder"
    );
    let mut files = Vec::new();
    for entry in fs::read_dir(&store)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(time) = name
            .to_str()
            .and_then(|n| n.strip_prefix("rilldisk-"))
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        files.push((time, entry.path()));
    }
    files.sort_unstable();
    let mut previous = Vec::new();
    let mut remaining = super::BASELINE_LIMIT;
    let mut saved = None;
    for (time, path) in files.iter().skip(files.len().saturating_sub(window)) {
        let bytes = read_local(path, remaining)?;
        remaining -= bytes.len();
        let mut row: Record = serde_json::from_slice(&bytes)?;
        ensure!(
            *time == row.scan.started_unix_ms,
            "Unexpected history timestamp"
        );
        saved = row.budget;
        if !previous.is_empty() {
            row.scan.folders.clear();
        }
        previous.push(row.scan);
    }
    let budget = budget.or(saved);
    let over = budget.map(|b| scan.logical_bytes.saturating_sub(b));
    let forecast = if previous.is_empty() {
        None
    } else {
        Some(insights::history(&previous, &scan, budget).map_err(anyhow::Error::msg)?)
    };
    let changes = previous
        .first()
        .map(|old| scan.changes(old))
        .transpose()
        .map_err(anyhow::Error::msg)?;
    let value = json!({
        "previous_scans": previous.len(),
        "logical_bytes": scan.logical_bytes,
        "budget_bytes": budget,
        "over_budget_bytes": over,
        "trend": forecast,
        "folders": changes
    });
    let dest = store.join(format!("rilldisk-{}.json", scan.started_unix_ms));
    let data = serde_json::to_vec(&Record { scan, budget })?;
    ensure!(data.len() <= super::BASELINE_LIMIT, "Summary too large");
    publish_history(&dest, |file| file.write_all(&data))?;
    Ok((value, over.is_some_and(|v| v > 0)))
}

fn publish_history(
    dest: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Result<()> {
    let mut staged =
        tempfile::NamedTempFile::new_in(dest.parent().context("Missing history directory")?)?;
    write(staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(dest)
        .context("Cannot publish a new history file")?;
    Ok(())
}

pub fn disks(s: &Snapshot, docker: Option<&Path>) -> Result<Value> {
    let mut usage = Vec::new();
    if let Some(file) = docker {
        for line in std::str::from_utf8(&read_local(file, 1 << 20)?)?
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            let row: Value = serde_json::from_str(line)?;
            ensure!(
                row["Type"].is_string()
                    && row["Size"].is_string()
                    && row["Reclaimable"].is_string(),
                "Expected docker system df JSON lines"
            );
            usage.push(
                json!({"category":row["Type"],"size":row["Size"],"reclaimable":row["Reclaimable"]}),
            );
        }
        ensure!(!usage.is_empty(), "Docker export is empty");
    }
    let filter = rilldisk_core::search::Filter::parse("type:vm", 0);
    let (total, ids) = filter.largest(s, 500);
    let images: Vec<_> = ids
        .iter()
        .map(|&id| {
            let entry = &s.entries[id];
            let path = s.path(id);
            let lower = path.to_string_lossy().to_lowercase();
            let hint = if lower.contains("docker") {
                "possible_docker"
            } else if lower.contains("wsl") || lower.ends_with("ext4.vhdx") {
                "possible_wsl"
            } else {
                "virtual_disk"
            };
            json!({
                "path": path.to_string_lossy(),
                "hint": hint,
                "logical_bytes": entry.logical_bytes,
                "host_allocated_bytes": entry.allocated_bytes,
                "duplicate_link": entry.hard_link_duplicate,
                "guest_used_bytes": null,
                "mounted": null
            })
        })
        .collect();
    Ok(json!({
        "scan_complete": s.summary.complete,
        "total": total,
        "truncated": total > images.len(),
        "images": images,
        "docker_export": docker.map(|_|usage),
        "notice": "Engine totals are independent of host images. Never remove an image based on file size."
    }))
}

#[test]
fn history_never_publishes_partial_records_or_overwrites_existing_scans() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("rilldisk-42.json");
    assert!(
        publish_history(&dest, |file| {
            file.write_all(b"{")?;
            assert!(!dest.exists());
            Err(std::io::Error::other("simulated write failure"))
        })
        .is_err()
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    publish_history(&dest, |file| file.write_all(b"{}")).unwrap();
    assert!(publish_history(&dest, |file| file.write_all(b"other")).is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"{}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
