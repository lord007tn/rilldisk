// SPDX-License-Identifier: AGPL-3.0-only
use std::{fs, process::Command};

#[test]
fn cli_json_jsonl_and_partial_exit_codes() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("sample.txt"), b"hello world").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["summary"]["logical_bytes"], 11);
    assert_eq!(result["summary"]["complete"], true);
    let output = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .args(["--format", "jsonl", "--max-entries", "1"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let lines = String::from_utf8(output.stdout).unwrap();
    let first: serde_json::Value = serde_json::from_str(lines.lines().next().unwrap()).unwrap();
    assert_eq!(first["type"], "summary");
    assert_eq!(first["data"]["complete"], false);
    let table = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .args(["--max-entries", "1"])
        .output()
        .unwrap();
    assert_eq!(table.status.code(), Some(2));
    assert!(
        String::from_utf8(table.stdout)
            .unwrap()
            .contains("PARTIAL:")
    );
}

#[test]
fn cli_never_overwrites_an_existing_report() {
    let root = tempfile::tempdir().unwrap();
    let output_path = root.path().join("existing.json");
    fs::write(&output_path, "preserve me").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .arg("--output")
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read_to_string(output_path).unwrap(), "preserve me");
}

#[test]
fn broken_pipe_preserves_partial_scan_exit_status() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("file.txt"), b"data").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .args(["--format", "json", "--max-entries", "1"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(2));
}

fn cleanup_fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let write = |path: &str, bytes: usize| {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1_u8; bytes]).unwrap();
    };
    write("app/Cargo.toml", 10);
    write("app/target/debug/app.bin", 40_000);
    write("web/package.json", 10);
    write("web/node_modules/a/index.js", 20_000);
    write("wt/feature/.git", 40);
    write("wt/feature/notes.md", 500);
    root
}

fn reclaim_delete(root: &std::path::Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("reclaim")
        .arg(root)
        .args(["--min-size", "0", "--delete"])
        .args(extra)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn reclaim_delete_refuses_without_confirmation_when_not_interactive() {
    let root = cleanup_fixture();
    let output = reclaim_delete(root.path(), &["--permanent"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("without confirmation"), "{stderr}");
    assert!(root.path().join("app/target/debug/app.bin").exists());
    assert!(root.path().join("web/node_modules/a/index.js").exists());
    // --permanent and --yes only make sense with --delete.
    let output = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("reclaim")
        .arg(root.path())
        .args(["--permanent", "--yes"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(root.path().join("app/target").exists());
}

#[test]
fn reclaim_delete_removes_safe_candidates_and_keeps_review_items() {
    let root = cleanup_fixture();
    let output = reclaim_delete(root.path(), &["--permanent", "--yes", "--format", "json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["mode"], "permanent");
    assert_eq!(report["removed"], 2);
    assert_eq!(report["failed"], 0);
    assert!(report["available_before_bytes"].is_u64());
    assert!(report["available_after_bytes"].is_u64());
    assert!(report["freed_bytes"].as_u64().unwrap() >= 60_000);
    assert!(
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["status"] == "removed")
    );
    assert!(!root.path().join("app/target").exists());
    assert!(!root.path().join("web/node_modules").exists());
    assert!(root.path().join("app/Cargo.toml").exists());
    // The linked worktree is "review first" and was not selected.
    assert!(root.path().join("wt/feature/notes.md").exists());

    // Named explicitly, it is removed and the prune follow-up is reported.
    let output = reclaim_delete(root.path(), &["--safety", "review", "--permanent", "--yes"]);
    assert_eq!(output.status.code(), Some(0));
    let table = String::from_utf8(output.stdout).unwrap();
    assert!(table.contains("Deleted 1 folders"), "{table}");
    assert!(table.contains("git worktree prune"), "{table}");
    assert!(!root.path().join("wt/feature").exists());
}

/// The protected-paths file and `--protect` keep folders out of the list and out
/// of `--delete`. Uses a private state folder, never the user's own list.
#[test]
fn protected_paths_are_neither_listed_nor_deleted() {
    let root = cleanup_fixture();
    let state = tempfile::tempdir().unwrap();
    let folder = if cfg!(windows) {
        state.path().join("RillDisk")
    } else if cfg!(target_os = "macos") {
        state.path().join("Library/Application Support/RillDisk")
    } else {
        state.path().join("rilldisk")
    };
    fs::create_dir_all(&folder).unwrap();
    let web = root.path().join("web");
    fs::write(
        folder.join("protected-paths.txt"),
        format!("# client work\n{}\n", web.display()),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rilldisk"))
            .arg("reclaim")
            .arg(root.path())
            .args(["--min-size", "0"])
            .args(args)
            .env("LOCALAPPDATA", state.path())
            .env("XDG_STATE_HOME", state.path())
            .env("HOME", state.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let target = root.path().join("app/target");
    let output = run(&["--format", "json", "--protect", target.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["protected_excluded"], 2, "{report:#}");
    let paths: Vec<&str> = report["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(paths[0].ends_with("feature"), "{paths:?}");

    let table = run(&[]);
    assert!(
        String::from_utf8_lossy(&table.stdout)
            .contains("Not listed: 1 candidate(s) under your protected paths")
    );

    let summary = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("scan")
        .arg(root.path())
        .env("LOCALAPPDATA", state.path())
        .env("XDG_STATE_HOME", state.path())
        .env("HOME", state.path())
        .output()
        .unwrap();
    assert!(summary.status.success());
    let text = String::from_utf8_lossy(&summary.stdout);
    assert!(text.contains("in 2 candidates."), "{text}");

    // Only the file applies now: app/target goes, web/node_modules stays.
    let output = run(&["--delete", "--permanent", "--yes", "--format", "json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["removed"], 1, "{result:#}");
    assert!(!target.exists());
    assert!(web.join("node_modules/a/index.js").exists());

    let relative = run(&["--protect", "relative/dir"]);
    assert!(!relative.status.success());
    assert!(String::from_utf8_lossy(&relative.stderr).contains("not an absolute path"));
}

#[test]
fn storage_insights_round_trip_with_synthetic_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let baseline = temp.path().join("before.json");
    let project = root.join("project");
    fs::create_dir_all(project.join("target")).unwrap();
    fs::write(project.join("Cargo.toml"), b"[package]").unwrap();
    fs::write(project.join("target/build"), vec![3; 65536]).unwrap();
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
            .arg(cmd)
            .arg(&root)
            .args(args)
            .env("LOCALAPPDATA", temp.path())
            .env("XDG_STATE_HOME", temp.path())
            .env("HOME", temp.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let before = run("baseline", &[]);
    fs::write(&baseline, serde_json::to_vec(&before).unwrap()).unwrap();
    fs::write(project.join("disk.vhdx"), vec![0; 16384]).unwrap();
    fs::write(root.join("disk.vhdx"), vec![1; 16384]).unwrap();
    let change = run(
        "compare",
        &["--baseline", baseline.to_str().unwrap(), "--budget", "32KB"],
    );
    assert_eq!(change["logical_change_bytes"], 32768);
    assert_eq!(change["folders"][0]["name"], "project");
    assert_eq!(change["over_budget_bytes"], 65545);
    assert!(change["linear_days_to_budget"].is_null());
    let middle = temp.path().join("middle.json");
    fs::write(&middle, serde_json::to_vec(&run("baseline", &[])).unwrap()).unwrap();
    let over = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
        .arg("compare")
        .arg(&root)
        .arg("--baseline")
        .arg(&baseline)
        .arg("--baseline")
        .arg(&middle)
        .args(["--budget", "32KB", "--fail-over-budget"])
        .output()
        .unwrap();
    assert_eq!(over.status.code(), Some(4));
    let trend: serde_json::Value = serde_json::from_slice(&over.stdout).unwrap();
    assert_eq!(trend["history"].as_array().unwrap().len(), 3);
    assert_eq!(trend["history"][2]["over_budget_bytes"], 65545);
    let matches = run("matches", &["--min-size", "1KB"]);
    assert_eq!(matches["content_verified"], false);
    assert_eq!(matches["groups"][0].as_array().unwrap().len(), 2);
    let search = run("search", &["type:vm size:>1KB folder:project"]);
    assert_eq!(search["total"], 1);
    let plan = run("plan", &["--recover", "1MB", "--idle-days", "0"]);
    assert_eq!(plan["items"].as_array().unwrap().len(), 1);
    assert_eq!(plan["items"][0]["category"], "build_output");
    assert!(project.join("target/build").exists());
    fs::hard_link(project.join("target/build"), temp.path().join("outside")).unwrap();
    let checked = run(
        "plan",
        &["--recover", "1MB", "--idle-days", "0", "--verify-links"],
    );
    assert_eq!(checked["link_check"]["additional_linked_files"], 1);
    assert_eq!(
        checked["link_check"]["excluded_allocation_bytes"],
        plan["proposal"]["estimated_bytes"]
    );
    assert_eq!(checked["proposal"]["estimated_bytes"], 0);
    assert!(checked["items"].as_array().unwrap().is_empty());
    assert!(temp.path().join("outside").exists());
}

#[test]
fn compare_only_the_requested_pair_with_explicit_consent() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    let link = temp.path().join("another name");
    let mut bytes = vec![7; 65537];
    fs::write(&a, &bytes).unwrap();
    fs::write(&b, &bytes).unwrap();
    fs::hard_link(&a, &link).unwrap();
    let run = |right: &std::path::Path, consent: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rilldisk"));
        cmd.arg("verify-pair").arg(&a).arg(right);
        if consent {
            cmd.arg("--read-contents");
        }
        cmd.output().unwrap()
    };
    let check = |right: &std::path::Path, equal, same| {
        let output = run(right, true);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["same_file"], same);
        assert_eq!(result["equal_contents"], equal);
    };
    assert!(!run(&b, false).status.success());
    assert!(!run(temp.path(), true).status.success());
    check(&b, true, false);
    check(&link, true, true);
    bytes[65536] = 9;
    fs::write(&b, &bytes).unwrap();
    check(&b, false, false);
    fs::write(&b, b"short").unwrap();
    check(&b, false, false);
    #[cfg(unix)]
    {
        let symlink = temp.path().join("redirect");
        std::os::unix::fs::symlink(&a, &symlink).unwrap();
        assert!(!run(&symlink, true).status.success());
    }
}

#[cfg(windows)]
#[test]
fn running_executable_protects_its_worktree_including_sibling_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let tree = root.join("workspace");
    fs::create_dir_all(tree.join("target")).unwrap();
    fs::write(tree.join(".git"), "gitdir: elsewhere").unwrap();
    fs::write(tree.join("Cargo.toml"), "[package]").unwrap();
    fs::write(tree.join("target/build"), vec![2; 65536]).unwrap();
    let exe = tree.join("tool.exe");
    fs::copy(env!("CARGO_BIN_EXE_rilldisk"), &exe).unwrap();
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(&exe)
            .arg(cmd)
            .arg(&root)
            .args(args)
            .env("LOCALAPPDATA", temp.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let listed = run("workspaces", &["--check-processes"]);
    let wt = &listed["workspaces"][0]["worktree"];
    assert_eq!(wt["category"], "git_worktree");
    assert_eq!(
        listed["process_check"]["running_in_candidates"][0],
        wt["entry_id"]
    );
    assert!(wt["suggested_action"].as_str().unwrap().contains("running"));
    let plan = run("plan", &["--recover", "1MB", "--idle-days", "0"]);
    assert_eq!(plan["items"].as_array().unwrap().len(), 1);
    let guarded = run(
        "plan",
        &["--recover", "1MB", "--idle-days", "0", "--check-processes"],
    );
    assert!(guarded["items"].as_array().unwrap().is_empty());
    assert_eq!(guarded["proposal"]["estimated_bytes"], 0);
}

#[test]
fn explicit_owners_budget_and_virtual_disks_stay_separate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let store = temp.path().join("history");
    fs::create_dir(&store).unwrap();
    let wt = root.join("checkout");
    fs::create_dir_all(wt.join("target")).unwrap();
    fs::write(wt.join(".git"), "gitdir: elsewhere").unwrap();
    fs::write(wt.join("Cargo.toml"), "[package]").unwrap();
    fs::write(wt.join("target/app"), vec![1; 32768]).unwrap();
    fs::write(root.join("ext4.vhdx"), vec![0; 4096]).unwrap();
    let run = |command: &str, args: &[&str], expected| {
        let out = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
            .arg(command)
            .arg(&root)
            .args(args)
            .env("LOCALAPPDATA", temp.path())
            .env("HOME", temp.path())
            .env("XDG_STATE_HOME", temp.path())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if expected == 1 {
            return serde_json::Value::Null;
        }
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let owner = temp.path().join("owner.json");
    fs::write(
        &owner,
        serde_json::json!([{"workspace":wt.canonicalize().unwrap(),"client":"editor"}]).to_string(),
    )
    .unwrap();
    let path = owner.to_str().unwrap();
    let listed = run("workspaces", &["--owners", path], 0);
    assert_eq!(
        listed["declared_owners"]["worktrees"][0]["client"],
        "editor"
    );
    let plan = run(
        "plan",
        &["--owners", path, "--idle-days", "0", "--recover", "1MB"],
        0,
    );
    assert!(plan["items"].as_array().unwrap().is_empty());
    fs::write(&owner, "[]oops").unwrap();
    run("workspaces", &["--owners", path], 1);
    let dir = store.to_str().unwrap();
    run("history", &["--store", dir, "--budget", "1KB"], 0);
    fs::write(wt.join("project.txt"), vec![9; 111]).unwrap();
    let row = run("history", &["--store", dir, "--fail-over-budget"], 4);
    assert_eq!(row["budget_bytes"], 1024);
    assert_eq!(row["previous_scans"], 1);
    assert_eq!(row["folders"][0]["name"], "checkout");
    assert_eq!(fs::read_dir(&store).unwrap().count(), 2);
    let usage = temp.path().join("df.jsonl");
    fs::write(
        &usage,
        r#"{"Type":"Images","Size":"2GB","Reclaimable":"500MB"}"#,
    )
    .unwrap();
    let disks = run(
        "virtual-disks",
        &["--docker-usage", usage.to_str().unwrap()],
        0,
    );
    assert_eq!(disks["images"][0]["hint"], "possible_wsl");
    assert!(disks["images"][0]["guest_used_bytes"].is_null());
    assert_eq!(disks["docker_export"][0]["size"], "2GB");
}

#[test]
fn rehearsal_and_hibernation_require_live_copies_and_confirmation() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let project = t.path().join("project");
    fs::create_dir_all(project.join("target")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]").unwrap();
    fs::write(project.join(".gitignore"), "target/\n").unwrap();
    fs::write(project.join("target/build"), vec![8; 65536]).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "base",
        ],
    ] {
        assert!(
            Command::new("git")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_OBJECT_DIRECTORY")
                .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                .current_dir(&project)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let invoke = |args: &[&str], success: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
            .current_dir(t.path())
            .env("LOCALAPPDATA", t.path())
            .env("HOME", t.path())
            .env("XDG_STATE_HOME", t.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if success {
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
        } else {
            serde_json::Value::Null
        }
    };
    invoke(&["checkpoint", "project", "backup"], false);
    assert!(!t.path().join("backup").exists());
    let checkpoint = invoke(
        &["checkpoint", "project", "backup", "--read-contents"],
        true,
    );
    let receipt = checkpoint["sha256"].as_str().unwrap();
    invoke(
        &[
            "restore",
            "backup",
            "restored",
            "--receipt",
            receipt,
            "--read-contents",
        ],
        true,
    );
    let mut args = vec![
        "hibernate",
        "project",
        "--checkpoint",
        "backup",
        "--restored",
        "restored",
        "--receipt",
        receipt,
        "--read-contents",
        "--idle-days",
        "0",
    ];
    let plan = invoke(&args, true);
    assert_eq!(plan["build_folders"].as_array().unwrap().len(), 1);
    assert_eq!(plan.get("process_check"), Some(&serde_json::Value::Null));
    #[cfg(windows)]
    {
        let denied = Command::new(env!("CARGO_BIN_EXE_rilldisk"))
            .current_dir(t.path())
            .args(&args)
            .arg("--move-to-trash")
            .output()
            .unwrap();
        assert_eq!(denied.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&denied.stderr).contains("--check-processes"));
        args.push("--check-processes");
        let checked = invoke(&args, true);
        assert_eq!(checked["build_folders"], plan["build_folders"]);
        assert!(checked["process_check"]["uninspected_processes"].is_u64());
    }
    args.push("--move-to-trash");
    invoke(&args, false);
    args.pop();
    assert!(project.join("target/build").exists());
    fs::write(project.join("target/new"), "late work").unwrap();
    invoke(&args, false);
    assert!(project.join("target/new").exists());
}
