// SPDX-License-Identifier: AGPL-3.0-only
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use rilldisk_core::{
    Backend, ReclaimDiscovery, ReclaimReport, Safety, ScanControl, ScanOptions, Snapshot, Summary,
    protect::{self, Protected},
    scan,
    search::parse_size,
    volumes,
};
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

mod cleanup;
mod mcp;
mod setup;
mod storage;
mod update;

const BASELINE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Parser)]
#[command(
    version,
    about = "Disk intelligence for Windows, Linux and macOS. Local metadata scans in native Rust.",
    after_help = "AGPL-3.0-only. Source: https://github.com/lord007tn/rilldisk"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct ScanArgs {
    path: PathBuf,
    /// Write to a NEW file. Existing files are never overwritten.
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=64))]
    threads: Option<u8>,
    /// Entries one scan may hold [default: as many as fit in half of the
    /// installed memory, at least 30,000,000]
    #[arg(long)]
    max_entries: Option<usize>,
    /// Linux/macOS: also enter other mounted filesystems below the path. Virtual
    /// filesystems such as /proc, /sys, /dev and /run are skipped either way.
    #[arg(long)]
    cross_filesystems: bool,
    #[command(flatten)]
    backend: BackendArgs,
}

#[derive(clap::Args)]
struct BackendArgs {
    /// How to enumerate. `auto` reads the NTFS Master File Table when scanning a
    /// whole NTFS drive as administrator (Windows) and walks directories
    /// otherwise; `mft` forces the MFT (administrator, NTFS; reads the whole
    /// table even for a folder); `dir` always walks directories.
    #[arg(long, value_enum, default_value = "auto")]
    backend: BackendArg,
}

#[derive(Clone, Copy, ValueEnum)]
enum BackendArg {
    Auto,
    Mft,
    Dir,
    /// RillDisk 0.1's directory walk, for comparisons.
    #[value(hide = true)]
    Legacy,
}

impl From<BackendArg> for Backend {
    fn from(value: BackendArg) -> Self {
        match value {
            BackendArg::Auto => Backend::Auto,
            BackendArg::Mft => Backend::Mft,
            BackendArg::Dir => Backend::Directory,
            BackendArg::Legacy => Backend::Legacy,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Preview idle ignored build output after verifying a checkpoint and a test restoration.
    Hibernate {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long)]
        checkpoint: PathBuf,
        #[arg(long)]
        restored: PathBuf,
        #[arg(long)]
        receipt: String,
        #[arg(long, required = true)]
        read_contents: bool,
        #[arg(long, default_value="10GiB", value_parser=parse_size)]
        max_size: u64,
        #[arg(long, default_value_t = 14)]
        idle_days: u64,
        /// Check running executable locations before planning and again after confirmation.
        #[cfg(windows)]
        #[arg(long)]
        check_processes: bool,
        /// Review interactively before moving eligible folders to Trash. No permanent mode.
        #[arg(long)]
        #[cfg_attr(windows, arg(requires = "check_processes"))]
        move_to_trash: bool,
    },
    /// Append a private scan summary and evaluate this project's saved logical budget.
    History {
        #[command(flatten)]
        args: ScanArgs,
        /// Existing private directory for one root. No automatic deletion.
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_parser=parse_size)]
        budget: Option<u64>,
        /// Compare up to this many previous summaries.
        #[arg(long, default_value_t=30, value_parser=clap::value_parser!(u8).range(1..=64))]
        window: u8,
        /// Return code 4 on a budget overrun.
        #[arg(long)]
        fail_over_budget: bool,
    },
    /// List up to 500 largest virtual disk images, optionally alongside Docker's own JSON lines.
    VirtualDisks {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long)]
        docker_usage: Option<PathBuf>,
    },
    /// Create a detached copy of a trusted Git workspace, including ignored files and local Git objects.
    Checkpoint {
        source: PathBuf,
        destination: PathBuf,
        #[arg(long, required = true)]
        read_contents: bool,
        #[arg(long, default_value = "10GiB", value_parser = parse_size)]
        max_size: u64,
    },
    /// Restore a trusted checkpoint into a new directory using its original SHA-256 receipt.
    Restore {
        source: PathBuf,
        destination: PathBuf,
        #[arg(long)]
        receipt: String,
        #[arg(long, required = true)]
        read_contents: bool,
        #[arg(long, default_value = "10GiB", value_parser = parse_size)]
        max_size: u64,
    },
    /// Save a private JSON summary of this root and its immediate folders.
    Baseline {
        #[command(flatten)]
        args: ScanArgs,
    },
    /// Compare folder growth against a previous baseline. JSON output.
    Compare {
        #[command(flatten)]
        args: ScanArgs,
        /// Repeat in chronological order for up to 64 private summaries.
        #[arg(long, required = true)]
        baseline: Vec<PathBuf>,
        /// Exit with code 4 when the current logical size exceeds the budget.
        #[arg(long, requires = "budget")]
        fail_over_budget: bool,
        /// Optional maximum logical size of the scanned project.
        #[arg(long, value_parser = parse_size)]
        budget: Option<u64>,
    },
    /// Simulate reclaiming additional space without removing anything. JSON output.
    Plan {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long, value_parser = parse_size)]
        recover: u64,
        #[arg(long, default_value_t = 14)]
        idle_days: u64,
        /// Recheck link counts for eligible files, including links outside the scan.
        #[arg(long)]
        verify_links: bool,
        /// Exclude candidates containing running programs and their subfolders (Windows).
        #[arg(long)]
        check_processes: bool,
        /// JSON list of workspace roots declared active by editors or agents.
        #[arg(long)]
        owners: Option<PathBuf>,
    },
    /// List worktrees and the generated folders inside each. Never removes anything.
    Workspaces {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long)]
        git: bool,
        /// Identify worktrees containing running programs (Windows).
        #[arg(long)]
        check_processes: bool,
        /// JSON list of workspace roots declared active by editors or agents.
        #[arg(long)]
        owners: Option<PathBuf>,
    },
    /// Search by name and filters such as type:vm, size:>1GB and modified:<7d.
    Search {
        #[command(flatten)]
        args: ScanArgs,
        query: String,
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
    },
    /// Compare the primary contents of exactly two regular files. Never removes files.
    VerifyPair {
        left: PathBuf,
        right: PathBuf,
        /// Consent to read the contents of these two files.
        #[arg(long, required = true)]
        read_contents: bool,
    },
    /// Find matching names and file lengths. Contents are not verified.
    Matches {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long, default_value = "10MiB", value_parser = parse_size)]
        min_size: u64,
    },

    /// Scan a directory or drive without reading file contents.
    Scan {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long, value_enum, default_value = "table")]
        format: Format,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=500))]
        top: u16,
    },
    /// Find space you can likely reclaim: worktrees, build output, dependency
    /// folders and caches. Only lists suggestions unless you pass --delete.
    #[command(
        after_help = "With --delete, the matching candidates (default: regenerable and cache) are listed and, after you confirm, moved to the Recycle Bin / Trash. Exit codes: 0 done, 2 partial scan (listing only), 3 some items failed or were refused, 130 cancelled, 1 error or not confirmed."
    )]
    Reclaim {
        #[command(flatten)]
        args: ScanArgs,
        #[arg(long, value_enum, default_value = "table")]
        format: ReportFormat,
        /// Hide candidates smaller than this (e.g. 500MB, 2GiB, 0).
        #[arg(long, default_value = "10MiB", value_parser = parse_size)]
        min_size: u64,
        /// Only these safety classes. With --delete the default is
        /// regenerable,cache; 'review' items are only removed when named here.
        #[arg(long, value_enum, value_delimiter = ',')]
        safety: Option<Vec<SafetyArg>>,
        /// Remove the listed candidates after confirmation. Moves them to the
        /// Recycle Bin / Trash unless --permanent is given.
        #[arg(long)]
        delete: bool,
        /// Delete immediately instead of moving to the Recycle Bin / Trash.
        #[arg(long, requires = "delete")]
        permanent: bool,
        /// Do not ask for confirmation. Required when stdin is not a terminal.
        #[arg(long, short = 'y', requires = "delete")]
        yes: bool,
        /// Ask Git about each linked worktree: uncommitted changes, commits that
        /// exist only there, locks and the last commit. Runs your `git` read-only
        /// (no index writes, no network). With --delete, worktrees that would lose
        /// work are left out.
        #[arg(long)]
        git: bool,
        /// With --git: a clean worktree with no commits or file changes for this
        /// many days is reported as idle.
        #[arg(long, default_value_t = rilldisk_core::git::DEFAULT_STALE_DAYS, requires = "git")]
        stale_days: u64,
        /// Never suggest or remove this folder, anything inside it or any folder
        /// containing it. Repeat for more. Adds to the paths listed one per line in
        /// protected-paths.txt in the RillDisk state folder (%LOCALAPPDATA%\RillDisk
        /// on Windows).
        #[arg(long, value_name = "PATH")]
        protect: Vec<PathBuf>,
    },
    /// List local drives with capacity and free space.
    Drives {
        #[arg(long, value_enum, default_value = "table")]
        format: ReportFormat,
    },
    /// Run the local MCP server over stdio (stdout is reserved for the protocol),
    /// or add it to your AI clients (`setup`) and check them (`doctor`).
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Mcp {
        #[command(subcommand)]
        action: Option<McpAction>,
        /// Explicitly allow scans under this directory. Repeat for more roots.
        #[arg(long, required = true, num_args = 1)]
        root: Vec<PathBuf>,
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=64))]
        threads: Option<u8>,
        /// Entries one scan may hold [default: as many as fit in half of the
        /// installed memory, at least 30,000,000]
        #[arg(long)]
        max_entries: Option<usize>,
        /// Linux/macOS: let scans enter other mounted filesystems below a root.
        #[arg(long)]
        cross_filesystems: bool,
        #[command(flatten)]
        backend: BackendArgs,
    },
    /// Check GitHub Releases for a newer RillDisk and install it after you
    /// confirm. Never runs on its own; RILLDISK_NO_UPDATE_CHECK=1 disables it.
    #[command(
        after_help = "Exit codes: 0 up to date or updated, 10 update available (--check), 11 updates unavailable here (disabled, package-managed or unsupported platform), 1 error."
    )]
    Update {
        /// Only report the current and latest versions; change nothing.
        #[arg(long)]
        check: bool,
        /// Install without asking for confirmation.
        #[arg(long, short = 'y', conflicts_with = "check")]
        yes: bool,
        /// Release channel. Defaults to prerelease for pre-release builds,
        /// stable otherwise, or RILLDISK_UPDATE_CHANNEL.
        #[arg(long, value_enum)]
        channel: Option<update::ChannelArg>,
        #[arg(long, value_enum, default_value = "table")]
        format: ReportFormat,
    },
}

#[derive(Subcommand)]
enum McpAction {
    /// Add RillDisk to installed AI clients (Claude Code, Codex, Cursor, VS Code...).
    /// Shows the exact change and asks before writing; keeps a backup.
    #[command(
        after_help = "Clients: claude-code, claude-desktop, codex, cursor, vscode, windsurf, gemini, zed, opencode, cline.
Only the `rilldisk` entry is written or removed. See docs/MCP.md."
    )]
    Setup {
        /// Client to change. Repeat for more.
        #[arg(long = "client", value_name = "NAME", conflicts_with = "all")]
        clients: Vec<String>,
        /// Every installed client (with --remove: every client that has the entry).
        #[arg(long)]
        all: bool,
        /// Show the changes without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Remove the RillDisk entry instead of adding it.
        #[arg(long)]
        remove: bool,
        /// Apply without asking.
        #[arg(long, short = 'y', conflicts_with = "dry_run")]
        yes: bool,
        /// Directory the server may scan (default: your home folder). Repeat for more.
        #[arg(long = "root", value_name = "DIR")]
        roots: Vec<PathBuf>,
    },
    /// Show which AI clients are installed and configured, and test each
    /// configured RillDisk entry with a real MCP handshake. Changes nothing.
    #[command(after_help = "Exit codes: 0 all configured entries answered, 1 a check failed.")]
    Doctor {
        #[arg(long, value_enum, default_value = "table")]
        format: ReportFormat,
        /// Seconds to wait for each server.
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=120))]
        timeout: u64,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Table,
    Json,
    Jsonl,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum SafetyArg {
    Regenerable,
    Cache,
    Review,
}

impl SafetyArg {
    fn matches(self, safety: Safety) -> bool {
        matches!(
            (self, safety),
            (SafetyArg::Regenerable, Safety::Regenerable)
                | (SafetyArg::Cache, Safety::Cache)
                | (SafetyArg::Review, Safety::Review)
        )
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ReportFormat {
    Table,
    Json,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<ExitCode> {
    use rilldisk_core::insights::{self, Baseline};
    match Cli::parse().command {
        Command::Checkpoint {
            source,
            destination,
            max_size,
            read_contents,
        } => {
            anyhow::ensure!(read_contents, "Explicit content consent required");
            let result =
                rilldisk_core::recovery::copy_workspace(&source, &destination, max_size, None)?;
            println!("{}", serde_json::to_string(&result)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Restore {
            source,
            destination,
            max_size,
            read_contents,
            receipt,
        } => {
            anyhow::ensure!(read_contents, "Explicit content consent required");
            let result = rilldisk_core::recovery::copy_workspace(
                &source,
                &destination,
                max_size,
                Some(&receipt),
            )?;
            println!("{}", serde_json::to_string(&result)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::History {
            args,
            store,
            budget,
            window,
            fail_over_budget,
        } => {
            let mut exceeded = false;
            let code = run(args, Hint::Stderr, |w, s| {
                let (report, over) = storage::record(s, &store, budget, window as usize)?;
                exceeded = over;
                writeln!(w, "{report}")?;
                Ok(())
            })
            .await?;
            Ok(if exceeded && fail_over_budget {
                ExitCode::from(4)
            } else {
                code
            })
        }
        Command::VirtualDisks { args, docker_usage } => {
            run(args, Hint::Stderr, |w, s| {
                writeln!(w, "{}", storage::disks(s, docker_usage.as_deref())?)?;
                Ok(())
            })
            .await
        }
        Command::Hibernate {
            args,
            checkpoint,
            restored,
            receipt,
            read_contents,
            max_size,
            idle_days,
            #[cfg(windows)]
            check_processes,
            move_to_trash,
        } => {
            use rilldisk_core::recovery::{ignored_build, verify_rehearsal};
            anyhow::ensure!(
                read_contents && args.output.is_none() && !args.cross_filesystems,
                "Use --read-contents with local, terminal output"
            );
            let mut code = 0;
            let scan_code = run(args, Hint::Off, |writer, snapshot| {
                anyhow::ensure!(
                    snapshot.summary.complete,
                    "Hibernation requires a complete scan"
                );
                let root = &snapshot.summary.root;
                let check = || verify_rehearsal(root, &checkpoint, &restored, &receipt, max_size);
                check()?;
                let (mut report, mut guard) = insight_report(snapshot)?;
                #[cfg(not(windows))]
                let check_processes = false;
                let activity = check_processes
                    .then(|| rilldisk_core::activity::check(&mut report, Some(&mut guard)))
                    .transpose()?;
                guard.protect_tree(&root.join(".git"), "Git administration data");
                let plan = insights::propose(snapshot, &report, u64::MAX, idle_days, &guard);
                let ids: std::collections::HashSet<_> = plan.entries.into_iter().collect();
                report.retain(|c| ids.contains(&c.entry_id) && ignored_build(root, c));
                report.capture_cleanup_identities();
                if move_to_trash {
                    if let Some(check) = &activity {
                        report_process_check("Before confirmation", check);
                    }
                    let options = cleanup::Options {
                        permanent: false,
                        yes: false,
                        json: false,
                        protected: Default::default(),
                    };
                    code = cleanup::run(writer, snapshot, &report, options, || {
                        check()?;
                        anyhow::ensure!(
                            report.candidates.iter().all(|c| ignored_build(root, c)),
                            "Git eligibility changed. Stopping."
                        );
                        if check_processes {
                            let active = rilldisk_core::activity::check(&mut report.clone(), None)?;
                            report_process_check("After confirmation", &active);
                            anyhow::ensure!(
                                active.running_in_candidates.is_empty(),
                                "A program is running in the selection. Stopping."
                            );
                        }
                        Ok(())
                    })?;
                } else {
                    let preview = serde_json::json!({
                        "preview": true,
                        "verified_restore": true,
                        "process_check": activity,
                        "build_folders": report.candidates
                    });
                    writeln!(writer, "{preview}")?;
                }
                Ok(())
            })
            .await?;
            Ok(if code == 0 {
                scan_code
            } else {
                ExitCode::from(code)
            })
        }
        Command::Baseline { args } => {
            run(args, Hint::Stderr, |w, s| {
                let baseline = Baseline::capture(s).map_err(anyhow::Error::msg)?;
                let encoded = serde_json::to_vec(&baseline)?;
                anyhow::ensure!(encoded.len() < BASELINE_LIMIT, "Baseline exceeds 16 MiB");
                w.write_all(&encoded)?;
                writeln!(w)?;
                Ok(())
            })
            .await
        }
        Command::Compare {
            args,
            baseline,
            budget,
            fail_over_budget,
        } => {
            let previous = read_baselines(&baseline)?;
            let old = &previous[0];
            let mut exceeded = false;
            let code = run(args, Hint::Stderr, |w, s| {
                let new = Baseline::capture(s).map_err(anyhow::Error::msg)?;
                let history =
                    insights::history(&previous, &new, budget).map_err(anyhow::Error::msg)?;
                let changes = new.changes(old).map_err(anyhow::Error::msg)?;
                exceeded = budget.is_some_and(|b| new.logical_bytes > b);
                let elapsed = new.started_unix_ms - old.started_unix_ms;
                let growth = new.logical_bytes as i128 - old.logical_bytes as i128;
                anyhow::ensure!(
                    growth >= i64::MIN as i128,
                    "Baseline size exceeds supported change range"
                );
                writeln!(
                    w,
                    "{}",
                    serde_json::json!({
                    "root":new.root,
                    "elapsed_ms":elapsed,
                    "logical_change_bytes":growth,
                    "before_allocated_bytes":old.allocated_bytes,
                    "after_allocated_bytes":new.allocated_bytes,
                    "budget_bytes":budget,
                    "over_budget_bytes":budget.map(|b|new.logical_bytes.saturating_sub(b)),
                    "linear_days_to_budget":history.linear_days_to_budget,
                    "median_bytes_per_day":history.median_bytes_per_day,
                    "history":history.points,
                    "folders":changes
                    })
                )?;
                Ok(())
            })
            .await?;
            Ok(if exceeded && fail_over_budget {
                ExitCode::from(4)
            } else {
                code
            })
        }
        Command::Search { args, query, limit } => run(args, Hint::Stderr, |w, s| {
            let filter = rilldisk_core::search::Filter::parse(&query, now_ms());
            let (total, ids) = filter.largest(s, limit as usize);
            let entries = ids.into_iter().map(|id| s.view(id)).collect::<Vec<_>>();
            writeln!(
                w,
                "{}",
                serde_json::json!({"complete":s.summary.complete,"total":total,"entries":entries})
            )?;
            Ok(())
        })
        .await,
        Command::VerifyPair {
            left,
            right,
            read_contents,
        } => {
            anyhow::ensure!(read_contents, "Pass --read-contents to compare files");
            let result = rilldisk_core::comparison::verify_pair(&left, &right)?;
            println!("{}", serde_json::to_string(&result)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Matches { args, min_size } => {
            run(args, Hint::Stderr, |w, s| {
                let groups = insights::possible_duplicates(s, min_size)
                    .into_iter()
                    .map(|ids| ids.into_iter().map(|i| s.view(i)).collect::<Vec<_>>())
                    .collect::<Vec<_>>();
                writeln!(
                    w,
                    "{}",
                    serde_json::json!({
                    "complete":s.summary.complete,
                    "content_verified":false,
                    "groups":groups
                    })
                )?;
                Ok(())
            })
            .await
        }
        Command::Plan {
            args,
            recover,
            idle_days,
            verify_links,
            check_processes,
            owners,
        } => {
            run(args, Hint::Stderr, |w, s| {
                let (mut report, mut guard) = insight_report(s)?;
                let activity = check_processes
                    .then(|| rilldisk_core::activity::check(&mut report, Some(&mut guard)))
                    .transpose()?;
                let declared = storage::owners(owners.as_deref(), &mut report, Some(&mut guard))?;
                let (report, check) = if verify_links {
                    let (report, check) = insights::check_plan_links(s, report, idle_days, &guard)?;
                    (report, Some(check))
                } else {
                    (report, None)
                };
                let plan = insights::propose(s, &report, recover, idle_days, &guard);
                let items: std::collections::HashMap<_, _> =
                    report.candidates.iter().map(|c| (c.entry_id, c)).collect();
                let selected: Vec<_> = plan.entries.iter().map(|id| items[id]).collect();
                writeln!(
                    w,
                    "{}",
                    serde_json::json!({
                    "proposal":plan,
                    "link_check":check,
                    "declared_owners":declared,
                    "process_check": activity,
                    "items":selected,
                    "notice":report.notice
                    })
                )?;
                Ok(())
            })
            .await
        }
        Command::Workspaces {
            args,
            git,
            check_processes,
            owners,
        } => {
            run(args, Hint::Stderr, |w, s| {
                let (mut report, _) = insight_report(s)?;
                if git {
                    report.inspect_git(now_ms(), rilldisk_core::git::DEFAULT_STALE_DAYS);
                }
                let activity = check_processes
                    .then(|| rilldisk_core::activity::check(&mut report, None))
                    .transpose()?;
                let declared = storage::owners(owners.as_deref(), &mut report, None)?;
                writeln!(
                    w,
                    "{}",
                    serde_json::json!({
                    "complete":report.scan_complete,
                    "protected_excluded":report.protected_excluded,
                    "ownership_checked":false,
                    "declared_owners":declared,
                    "process_check":activity,
                    "workspaces":insights::workspaces(&report)
                    })
                )?;
                Ok(())
            })
            .await
        }
        Command::Update {
            check,
            yes,
            channel,
            format,
        } => {
            update::run(update::Args {
                check,
                yes,
                channel,
                json: matches!(format, ReportFormat::Json),
            })
            .await
        }
        Command::Mcp {
            action: Some(action),
            ..
        } => {
            tokio::task::spawn_blocking(move || match action {
                McpAction::Setup {
                    clients,
                    all,
                    dry_run,
                    remove,
                    yes,
                    roots,
                } => setup::run_setup(setup::SetupArgs {
                    clients,
                    all,
                    dry_run,
                    remove,
                    yes,
                    roots,
                }),
                McpAction::Doctor { format, timeout } => setup::run_doctor(
                    matches!(format, ReportFormat::Json),
                    std::time::Duration::from_secs(timeout),
                ),
            })
            .await?
        }
        Command::Mcp {
            action: None,
            root,
            threads,
            max_entries,
            cross_filesystems,
            backend,
        } => {
            mcp::serve(
                root,
                options(threads, max_entries, cross_filesystems, backend.backend),
            )
            .await?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Drives { format } => {
            let drives = volumes();
            let mut out = io::stdout().lock();
            match format {
                ReportFormat::Json => writeln!(out, "{}", serde_json::to_string(&drives)?)?,
                ReportFormat::Table => {
                    // Unix mount points are longer than drive letters.
                    let width = drives
                        .iter()
                        .map(|d| d.root.display().to_string().chars().count())
                        .max()
                        .unwrap_or(0)
                        .max(6);
                    writeln!(
                        out,
                        "{:<width$} {:>11} {:>11} {:>6}  {:<6} LABEL",
                        "DRIVE", "USED", "TOTAL", "USED%", "FS"
                    )?;
                    for d in &drives {
                        let used = d.total_bytes.saturating_sub(d.free_bytes);
                        writeln!(
                            out,
                            "{:<width$} {:>11} {:>11} {:>5.1}%  {:<6} {}",
                            d.root.display().to_string(),
                            human(used),
                            human(d.total_bytes),
                            used as f64 * 100.0 / d.total_bytes.max(1) as f64,
                            d.filesystem,
                            d.label
                        )?;
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Scan { args, format, top } => {
            let hint = if matches!(format, Format::Table) {
                Hint::Output
            } else {
                Hint::Stderr
            };
            run(args, hint, |writer, snapshot| {
                write_scan(writer, snapshot, format, top as usize)
            })
            .await
        }
        Command::Reclaim {
            args,
            format,
            min_size,
            safety,
            delete,
            permanent,
            yes,
            git,
            stale_days,
            protect,
        } if delete => {
            let extra = extra_protections(&protect)?;
            let code = std::cell::Cell::new(None);
            // No elevation hint: it would suggest removing folders as root.
            let scan_code = run(args, Hint::Off, |writer, snapshot| {
                let safety = safety.unwrap_or(vec![SafetyArg::Regenerable, SafetyArg::Cache]);
                let mut report = ReclaimDiscovery::new(snapshot).into_report(now_ms());
                report.retain(|c| {
                    c.logical_bytes >= min_size && safety.iter().any(|s| s.matches(c.safety))
                });
                apply_protections(&mut report, &extra);
                report.capture_cleanup_identities();
                if git {
                    report.inspect_git(now_ms(), stale_days);
                    let before = report.candidates.len();
                    report.retain(git_allows_removal);
                    let kept = before - report.candidates.len();
                    if kept > 0 {
                        eprintln!(
                            "Left out {kept} worktree(s) that Git says would lose work or could not check. Run `rilldisk reclaim --git` to see why."
                        );
                    }
                }
                code.set(Some(cleanup::run(
                    writer,
                    snapshot,
                    &report,
                    cleanup::Options {
                        permanent,
                        yes,
                        json: matches!(format, ReportFormat::Json),
                        protected: extra.clone(),
                    },
                    || Ok(()),
                )?));
                Ok(())
            })
            .await?;
            Ok(code.get().map_or(scan_code, ExitCode::from))
        }
        Command::Reclaim {
            args,
            format,
            min_size,
            safety,
            git,
            stale_days,
            protect,
            ..
        } => {
            let extra = extra_protections(&protect)?;
            let hint = if matches!(format, ReportFormat::Table) {
                Hint::Output
            } else {
                Hint::Stderr
            };
            run(args, hint, |writer, snapshot| {
                let mut report = ReclaimDiscovery::new(snapshot).into_report(now_ms());
                report.retain(|c| {
                    c.logical_bytes >= min_size
                        && safety
                            .as_ref()
                            .is_none_or(|s| s.iter().any(|s| s.matches(c.safety)))
                });
                apply_protections(&mut report, &extra);
                if git {
                    report.inspect_git(now_ms(), stale_days);
                }
                match format {
                    ReportFormat::Json => {
                        serde_json::to_writer(&mut *writer, &report)?;
                        writeln!(writer)?;
                        Ok(())
                    }
                    ReportFormat::Table => write_reclaim(writer, snapshot, &report, min_size),
                }
            })
            .await
        }
    }
}

/// Keep the oldest folder breakdown and only the totals of subsequent scans.
fn read_baselines(paths: &[PathBuf]) -> Result<Vec<rilldisk_core::insights::Baseline>> {
    use std::io::Read;
    anyhow::ensure!(
        !paths.is_empty() && paths.len() <= rilldisk_core::insights::MAX_BASELINES,
        "Choose between 1 and 64 baselines"
    );
    let mut remaining = BASELINE_LIMIT;
    let mut series = Vec::with_capacity(paths.len());
    for path in paths {
        let file = rilldisk_core::comparison::open_regular(path)?;
        let mut bytes = Vec::new();
        file.take(remaining as u64 + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= remaining, "Combined baselines exceed 16 MiB");
        remaining -= bytes.len();
        let mut scan: rilldisk_core::insights::Baseline = serde_json::from_slice(&bytes)?;
        if !series.is_empty() {
            scan.folders.clear();
        }
        series.push(scan);
    }
    Ok(series)
}

fn report_process_check(stage: &str, check: &rilldisk_core::activity::Activity) {
    eprintln!(
        "{stage}: {} processes could not be inspected. This check cannot establish inactivity.",
        check.uninspected_processes
    );
}

fn insight_report(snapshot: &Snapshot) -> Result<(ReclaimReport, rilldisk_core::cleanup::Guard)> {
    let mut report = ReclaimDiscovery::new(snapshot).into_report(now_ms());
    let guard = rilldisk_core::insights::planning_guard(&mut report).map_err(anyhow::Error::msg)?;
    Ok((report, guard))
}

/// The `--protect` paths. Relative paths are refused rather than guessed.
fn extra_protections(paths: &[PathBuf]) -> Result<Protected> {
    let mut protected = Protected::default();
    for path in paths {
        protected
            .add(path)
            .map_err(|problem| anyhow::anyhow!("--protect: {problem}"))?;
    }
    for problem in &protected.problems {
        eprintln!("warning: --protect: {problem}");
    }
    Ok(protected)
}

/// Leave out candidates under the user's protected paths (file and `--protect`).
/// An unreadable file is reported; `--delete` then refuses every item, because
/// the cleanup guard loads the same file.
fn apply_protections(report: &mut ReclaimReport, extra: &Protected) {
    let mut protected = match Protected::load() {
        Ok(protected) => protected,
        Err(error) => {
            eprintln!("warning: {error}; protected paths from it are not applied");
            Protected::default()
        }
    };
    for problem in &protected.problems {
        eprintln!("warning: {}: {problem}", protect::FILE_NAME);
    }
    protected.extend(extra);
    report.exclude_protected(&protected);
}

/// Where the elevation hint goes, if anywhere.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hint {
    /// At the end of table output.
    Output,
    /// On stderr, so JSON stays parseable.
    Stderr,
    /// Not at all (`reclaim --delete`).
    Off,
}

/// Scan with progress, Ctrl+C cancellation and safe output, then hand the
/// snapshot to `write`, followed by the elevation hint where `hint` says.
async fn run(
    args: ScanArgs,
    hint_to: Hint,
    write: impl FnOnce(&mut dyn Write, &Snapshot) -> Result<()>,
) -> Result<ExitCode> {
    let control = Arc::new(ScanControl::without_live_view());
    let exporting = Arc::new(AtomicBool::new(false));
    let signal_exporting = exporting.clone();
    let signal_control = control.clone();
    let signal = tokio::spawn(async move {
        while tokio::signal::ctrl_c().await.is_ok() {
            // A running cleanup stops between items rather than mid-folder.
            if cleanup::cancel_if_running() {
                continue;
            }
            if signal_exporting.load(Ordering::Relaxed) {
                std::process::exit(130);
            }
            signal_control.cancel();
        }
    });
    let progress_control = control.clone();
    let progress = tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            eprintln!(
                "Scanning: {} files, {} directories, {}",
                progress_control.files.load(Ordering::Relaxed),
                progress_control.directories.load(Ordering::Relaxed),
                human(progress_control.bytes.load(Ordering::Relaxed)),
            );
        }
    });
    let ScanArgs {
        path,
        output,
        threads,
        max_entries,
        cross_filesystems,
        backend,
    } = args;
    let options = options(threads, max_entries, cross_filesystems, backend.backend);
    // Only takes effect in an elevated terminal; never asks for elevation itself.
    let backup_privilege = rilldisk_core::enable_backup_privilege();
    let snapshot = tokio::task::spawn_blocking(move || scan(&path, options, control)).await;
    progress.abort();
    let snapshot = snapshot??;
    exporting.store(true, Ordering::Relaxed);
    let exit_code = ExitCode::from(if snapshot.summary.complete {
        0
    } else if snapshot.summary.cancelled {
        130
    } else {
        2
    });
    let hint = elevation_hint(
        &snapshot.summary,
        backup_privilege,
        &std::env::args_os().collect::<Vec<_>>(),
        output.as_deref(),
    );
    let mut writer: Box<dyn Write> = match output {
        Some(path) => Box::new(BufWriter::new(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .with_context(|| format!("cannot create new output {}", path.display()))?,
        )),
        None => Box::new(BufWriter::new(io::stdout().lock())),
    };
    let result = write(&mut writer, &snapshot).and_then(|()| {
        if hint_to == Hint::Output
            && let Some(hint) = &hint
        {
            writeln!(writer, "\n{hint}")?;
        }
        Ok(writer.flush()?)
    });
    if let Err(error) = result {
        if error
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
            || error
                .downcast_ref::<serde_json::Error>()
                .is_some_and(|e| e.io_error_kind() == Some(io::ErrorKind::BrokenPipe))
        {
            return Ok(exit_code);
        }
        return Err(error);
    }
    if !snapshot.summary.complete {
        eprintln!(
            "Partial scan: {} issues; cancelled={}. See JSON summary for details.",
            snapshot.summary.issue_count, snapshot.summary.cancelled
        );
        for issue in &snapshot.summary.issues {
            eprintln!("{}: {}", issue.path.display(), issue.message);
        }
        if hint_to == Hint::Stderr
            && let Some(hint) = &hint
        {
            eprintln!("{hint}");
        }
    }
    signal.abort();
    Ok(exit_code)
}

fn write_summary(writer: &mut dyn Write, snapshot: &Snapshot) -> Result<()> {
    let summary = &snapshot.summary;
    writeln!(writer, "RillDisk | {}", summary.root.display())?;
    writeln!(
        writer,
        "{} files | {} directories | {} ms | {}",
        summary.files, summary.directories, summary.elapsed_ms, summary.backend
    )?;
    writeln!(
        writer,
        "Logical: {} | Unique: {} | Allocated: {}",
        human(summary.logical_bytes),
        human(summary.unique_logical_bytes),
        summary
            .allocated_bytes
            .map(human)
            .unwrap_or("unknown".into())
    )?;
    if summary.skipped_mounts > 0 {
        writeln!(
            writer,
            "Not entered: {} mount points (sizes excluded). Virtual filesystems such as /proc are always skipped; --cross-filesystems includes other disks",
            summary.skipped_mounts
        )?;
    }
    if !summary.complete {
        writeln!(
            writer,
            "PARTIAL: {} issues ({} access denied); cancelled={}",
            summary.issue_count, summary.access_denied_count, summary.cancelled
        )?;
    }
    Ok(())
}

/// How to read the folders that were refused, when more rights would help, or why
/// they stayed unreadable although the scan ran elevated. Never elevates by itself.
/// `argv` is the command line as run (program first); `output` is `--output`.
fn elevation_hint(
    summary: &Summary,
    backup_privilege: bool,
    argv: &[OsString],
    output: Option<&Path>,
) -> Option<String> {
    let count = summary.access_denied_count;
    if count == 0 {
        return None;
    }
    let privacy = summary.privacy_denied_count;
    if summary.elevated {
        return if cfg!(windows) && !backup_privilege {
            Some(format!(
                "Note: running as administrator, but the backup privilege (SeBackupPrivilege) could not be enabled, so {} stayed unreadable. The account may lack the \"Back up files and directories\" right.",
                folders(count)
            ))
        } else if privacy > 0 {
            Some(format!(
                "Hint: {} could not be read even as root. {FULL_DISK_ACCESS}",
                folders(privacy)
            ))
        } else {
            None
        };
    }
    // Arguments that are not valid UTF-8 cannot be shown exactly, so then the
    // command is left out rather than printed with replacement characters.
    let command = argv
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
        .and_then(|args| rerun_command(&args, std::env::current_exe().ok().as_deref()));
    Some(hint_text(count, privacy, command.as_deref(), output))
}

const FULL_DISK_ACCESS: &str = "macOS privacy protection usually needs Full Disk Access for your terminal instead (System Settings > Privacy & Security > Full Disk Access), then a new terminal. If the terminal or the app that started rilldisk is sandboxed, its sandbox can also refuse these folders, and Full Disk Access does not lift that.";

fn folders(count: u64) -> String {
    if count == 1 {
        "1 protected folder".to_string()
    } else {
        format!("{count} protected folders")
    }
}

/// The unelevated route for `count` refused folders, `privacy` of which only Full
/// Disk Access lifts (macOS).
fn hint_text(count: u64, privacy: u64, command: Option<&str>, output: Option<&Path>) -> String {
    let plain = count.saturating_sub(privacy);
    let mut hint = String::from("Hint:");
    if plain > 0 {
        let route = if cfg!(windows) {
            "run from an elevated terminal (Run as administrator)".to_string()
        } else if let Some(command) = command {
            format!("run `sudo {command}`")
        } else {
            "rerun this command with `sudo`".to_string()
        };
        hint.push_str(&format!(" {route} to read {}.", folders(plain)));
        if let Some(output) = output {
            hint.push_str(&format!(
                " Remove or rename {} first: --output never overwrites a file.",
                output.display()
            ));
        }
    }
    if privacy > 0 {
        hint.push_str(&format!(" For {}, {FULL_DISK_ACCESS}", folders(privacy)));
    }
    hint
}

/// The command line as run, quoted for a POSIX shell. The program is the path it
/// was started with, so `./rilldisk` stays runnable under `sudo`. A bare name found
/// through `PATH` becomes `current_exe`, the resolved path, because `sudo` searches
/// its own `secure_path`, which may not list that directory.
fn rerun_command(argv: &[&str], current_exe: Option<&Path>) -> Option<String> {
    let (program, args) = argv.split_first()?;
    let program = if program.is_empty() {
        "rilldisk"
    } else if !program.contains('/')
        && let Some(exe) = current_exe
            .filter(|exe| exe.is_file())
            .and_then(|exe| exe.to_str())
    {
        exe
    } else {
        program
    };
    let mut command = shell_quote(program);
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    Some(command)
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@+%".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

fn write_scan(
    writer: &mut dyn Write,
    snapshot: &Snapshot,
    format: Format,
    top: usize,
) -> Result<()> {
    match format {
        Format::Json => {
            serde_json::to_writer(&mut *writer, snapshot)?;
            writeln!(writer)?;
        }
        Format::Jsonl => {
            serde_json::to_writer(
                &mut *writer,
                &serde_json::json!({
                "type":"summary", "data": snapshot.summary
                }),
            )?;
            writeln!(writer)?;
            for entry in &snapshot.entries {
                serde_json::to_writer(
                    &mut *writer,
                    &serde_json::json!({
                    "type":"entry", "data": snapshot.view(entry.id)
                    }),
                )?;
                writeln!(writer)?;
            }
        }
        Format::Table => {
            write_summary(writer, snapshot)?;
            writeln!(writer, "\n{:>12}  {:>12}  PATH", "LOGICAL", "ALLOCATED")?;
            for entry in snapshot.query(None, None, true, 0, top).1 {
                writeln!(
                    writer,
                    "{:>12}  {:>12}  {}{}",
                    human(entry.logical_bytes),
                    entry.allocated_bytes.map(human).unwrap_or("unknown".into()),
                    snapshot.path(entry.id).display(),
                    if entry.hard_link_duplicate {
                        " [hard link: already counted]"
                    } else {
                        ""
                    }
                )?;
            }
            let mut report = ReclaimDiscovery::new(snapshot).into_report(now_ms());
            apply_protections(&mut report, &Protected::default());
            if report.candidate_count > 0 {
                writeln!(
                    writer,
                    "\nPotential recovery: {} {} on disk ({} total size) in {} candidates. Run `rilldisk reclaim` on this path for details.",
                    estimate_word(&report),
                    human(report.total_exclusive_bytes),
                    human(report.total_logical_bytes),
                    report.candidate_count
                )?;
            }
        }
    }
    Ok(())
}

fn write_reclaim(
    writer: &mut dyn Write,
    snapshot: &Snapshot,
    report: &ReclaimReport,
    min_size: u64,
) -> Result<()> {
    write_summary(writer, snapshot)?;
    let outer = report.candidates.iter().filter(|c| c.nested_in.is_none());
    let size: u64 = outer.clone().map(|c| c.logical_bytes).sum();
    let frees: u64 = outer.map(|c| c.exclusive_bytes).sum();
    writeln!(
        writer,
        "\nPotential recovery: {} {} on disk ({} total size) in {} candidates (>= {}).",
        estimate_word(report),
        human(frees),
        human(size),
        report.candidates.len(),
        human(min_size)
    )?;
    writeln!(writer, "{}\n", report.notice)?;
    if report.protected_excluded > 0 {
        writeln!(
            writer,
            "Not listed: {} candidate(s) under your protected paths.\n",
            report.protected_excluded
        )?;
    }
    writeln!(
        writer,
        "{:>10}  {:>10}  {:<12} {:>6}  {:<26} PATH",
        "SIZE", "FREES", "SAFETY", "IDLE", "KIND"
    )?;
    for c in &report.candidates {
        writeln!(
            writer,
            "{:>10}  {:>10}  {:<12} {:>6}  {:<26} {}{}",
            human(c.logical_bytes),
            human(c.exclusive_bytes),
            c.safety.label(),
            c.idle_days.map(|d| format!("{d}d")).unwrap_or("?".into()),
            c.label,
            c.path.display(),
            if c.nested_in.is_some() {
                "  (inside another candidate)"
            } else {
                ""
            }
        )?;
        if let Some(git) = &c.git {
            writeln!(
                writer,
                "{:>22}  git: {} - {}",
                "",
                git.verdict.label(),
                git.summary
            )?;
            writeln!(
                writer,
                "{:>22}  next: {}{}",
                "",
                git.next_step.label(),
                if git.next_step == rilldisk_core::git::NextStep::Keep {
                    ""
                } else {
                    " (Git cannot see programs or assistant threads still using it)"
                }
            )?;
        }
        writeln!(writer, "{:>22}  -> {}", "", c.suggested_action)?;
    }
    let worktrees = report
        .candidates
        .iter()
        .filter(|c| c.is_linked_worktree())
        .count();
    if worktrees > 0 && report.candidates.iter().all(|c| c.git.is_none()) {
        writeln!(
            writer,
            "\nAdd --git to check the {worktrees} worktree(s) for uncommitted changes and commits that exist only there."
        )?;
    }
    Ok(())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn options(
    threads: Option<u8>,
    max_entries: Option<usize>,
    cross_filesystems: bool,
    backend: BackendArg,
) -> ScanOptions {
    ScanOptions {
        threads: threads.map_or_else(|| ScanOptions::default().threads, usize::from),
        max_entries: max_entries.unwrap_or_else(rilldisk_core::auto_max_entries),
        cross_filesystems,
        backend: backend.into(),
    }
}

pub(crate) fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

/// A folder scan can miss links outside the root.
pub(crate) fn estimate_word(report: &ReclaimReport) -> &'static str {
    if report.total_allocated_bytes.is_some() {
        "about"
    } else {
        "roughly (allocation unknown)"
    }
}

/// `reclaim --git --delete`: a linked worktree stays only with a Git report that
/// shows no Git-reported loss; a missing report counts as unchecked. Other
/// candidates are not Git's business.
fn git_allows_removal(candidate: &rilldisk_core::Candidate) -> bool {
    !candidate.is_linked_worktree()
        || candidate
            .git
            .as_ref()
            .is_some_and(|g| g.verdict.no_reported_loss())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_delete_keeps_linked_worktrees_only_with_a_clean_report() {
        use rilldisk_core::{Candidate, Category, git};
        let candidate = |category, label| Candidate {
            entry_id: 1,
            path: "/w/feature".into(),
            category,
            safety: Safety::Review,
            label,
            agent: None,
            reason: String::new(),
            suggested_action: String::new(),
            logical_bytes: 0,
            unique_logical_bytes: 0,
            allocated_bytes: None,
            file_count: 0,
            exclusive_bytes: 0,
            shared_bytes: 0,
            newest_modified_unix_ms: None,
            idle_days: None,
            nested_in: None,
            git: None,
            identity: None,
        };
        let report = |state: Result<git::GitState, String>| {
            Some(git::GitReport::new(
                state,
                std::path::Path::new("/w/feature"),
                Some(0),
                40 * 86_400_000,
                14,
            ))
        };
        let mut worktree = candidate(Category::GitWorktree, "Git worktree");
        assert!(
            !git_allows_removal(&worktree),
            "no report: unchecked, never allowed"
        );
        worktree.git = report(Err("the Git check did not finish".into()));
        assert!(!git_allows_removal(&worktree), "unknown");
        worktree.git = report(Ok(git::GitState {
            untracked_items: 1,
            head_commit_unix_ms: Some(0),
            ..Default::default()
        }));
        assert!(!git_allows_removal(&worktree), "untracked work");
        worktree.git = report(Ok(git::GitState {
            branch: Some("main".into()),
            head_commit_unix_ms: Some(0),
            ..Default::default()
        }));
        assert!(git_allows_removal(&worktree), "no Git-reported changes");
        // Not linked worktrees: Git has no say.
        assert!(git_allows_removal(&candidate(
            Category::BuildOutput,
            "Rust build output"
        )));
        assert!(git_allows_removal(&candidate(
            Category::GitWorktree,
            "Orphaned agent worktree"
        )));
    }

    #[test]
    fn rerun_command_quotes_for_a_shell() {
        assert_eq!(
            rerun_command(&["rilldisk", "scan", "/", "--format", "table"], None).unwrap(),
            "rilldisk scan / --format table"
        );
        // The program as it was started, so a binary outside PATH still runs.
        assert_eq!(
            rerun_command(&["./rilldisk", "scan", "/Volumes/My Disk", "it's"], None).unwrap(),
            r"./rilldisk scan '/Volumes/My Disk' 'it'\''s'"
        );
        assert_eq!(rerun_command(&["", "scan"], None).unwrap(), "rilldisk scan");
        assert_eq!(rerun_command(&[], None), None);
    }

    #[test]
    fn rerun_command_resolves_a_bare_program_name() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("my rilldisk");
        std::fs::write(&exe, b"").unwrap();
        let resolved = exe.to_str().unwrap();
        // Found through PATH: the resolved path, which sudo's secure_path need not list.
        assert_eq!(
            rerun_command(&["rilldisk", "scan", "/"], Some(&exe)).unwrap(),
            format!("{} scan /", shell_quote(resolved))
        );
        // A path as typed stays as typed.
        assert_eq!(
            rerun_command(&["./rilldisk", "scan"], Some(&exe)).unwrap(),
            "./rilldisk scan"
        );
        // An executable path that does not exist keeps the name as written.
        let missing = dir.path().join("gone");
        assert_eq!(
            rerun_command(&["rilldisk", "scan"], Some(&missing)).unwrap(),
            "rilldisk scan"
        );
    }

    #[test]
    fn hint_names_the_platform_route() {
        let hint = hint_text(211, 0, Some("rilldisk scan /"), None);
        assert!(hint.contains("211 protected folders"), "{hint}");
        if cfg!(windows) {
            assert!(hint.contains("Run as administrator"), "{hint}");
        } else {
            assert!(hint.contains("sudo rilldisk scan /"), "{hint}");
        }
        assert!(hint_text(1, 0, Some("x"), None).contains("1 protected folder"));
        // Not valid UTF-8: the folder count stays, the exact command is left out.
        let generic = hint_text(3, 0, None, None);
        assert!(generic.contains("3 protected folders"), "{generic}");
        // The first run created --output; the rerun must not reuse it as is.
        let output = hint_text(3, 0, Some("x"), Some(Path::new("report.json")));
        assert!(output.contains("Remove or rename report.json"), "{output}");
        // Only Full Disk Access helps: no sudo advice.
        let privacy = hint_text(2, 2, Some("x"), None);
        assert!(privacy.contains("Full Disk Access") && !privacy.contains("sudo"));
    }

    fn partial(access_denied_count: u64, privacy_denied_count: u64, elevated: bool) -> Summary {
        Summary {
            schema_version: 2,
            root: "/".into(),
            backend: "test",
            started_unix_ms: 0,
            elapsed_ms: 0,
            files: 0,
            directories: 0,
            skipped_links: 0,
            skipped_mounts: 0,
            hard_link_duplicates: 0,
            logical_bytes: 0,
            unique_logical_bytes: 0,
            allocated_bytes: None,
            issue_count: access_denied_count,
            access_denied_count,
            privacy_denied_count,
            issues: Vec::new(),
            cancelled: false,
            complete: false,
            entry_limit_reached: false,
            elevated,
        }
    }

    #[test]
    fn elevation_hint_gates_on_denials_and_rights() {
        let argv = ["rilldisk", "scan", "/"].map(OsString::from);
        let hint =
            |summary: &Summary, privilege: bool| elevation_hint(summary, privilege, &argv, None);
        assert!(hint(&partial(3, 0, false), false).is_some());
        assert!(hint(&partial(0, 0, false), false).is_none());
        // Elevated with the privilege: nothing more to suggest.
        assert!(hint(&partial(3, 0, true), true).is_none());
        // Elevated without it: Windows says why the folders stayed unreadable.
        let missing = hint(&partial(3, 0, true), false);
        assert_eq!(missing.is_some(), cfg!(windows));
        // Privacy protection outlasts root (only counted on macOS).
        let privacy = hint(&partial(2, 2, true), true).unwrap();
        assert!(privacy.contains("Full Disk Access"), "{privacy}");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_arguments_leave_out_the_command() {
        use std::os::unix::ffi::OsStringExt;
        let argv = [
            OsString::from("rilldisk"),
            OsString::from("scan"),
            OsString::from_vec(vec![b'/', 0xff]),
        ];
        let hint = elevation_hint(&partial(1, 0, false), false, &argv, None).unwrap();
        assert!(hint.contains("rerun this command with `sudo`"), "{hint}");
    }
}
