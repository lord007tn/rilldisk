# Roadmap

## Storage planning and history

The first implementation connects a space goal to the existing reviewed
cleanup flow. [Scope and privacy](docs/proposals/storage-insights.md)

| Area | Available in this branch | Next validation or capability |
| --- | --- | --- |
| Space goal | Additional bytes, minimum idle age, preview and shortfall | Compare rebuild costs beyond the desktop cache-only option |
| Accounting | Selection accounting, desktop and CLI link count verification, available space before and after | Test quotas and concurrent writes |
| Workspaces | Git ignored-item checks, generated-folder review and Windows CLI executable detection | Native editor and agent integrations beyond explicit ownership exports |
| History | In-memory desktop baseline, CLI history store and explicit files, two-scan MCP comparison | Desktop persistence, retention and deeper change attribution |
| Budgets | Saved project budgets, overrun exit code and median growth forecast | Forecast calibration, opt-in alerts and per-project policies |
| Exploration | Search by size, age, folder, extension and common file groups | Accessible filters, localization and application-level views |
| Duplicate discovery | Review names and sizes, explicitly compare the contents of two selected files | Keyboard and screen reader testing of desktop comparisons |
| Virtual disks | Host inventory, possible WSL and Docker image hints, optional Docker usage import | Distinguish host allocation from guest usage and protect mounted data |
| Performance | Bounded top results for search | Journal recovery tests, high-entry-count profiling and incremental refresh |
| Distribution | Native installers, optional Windows signing and Scoop manifest generation | Trusted certificate, channel publication and platform verification |

Track the time to the first useful plan, how often a goal is reached, the
observed change in available space and later regrowth in reproducible fixtures.
Keep concurrent writes, incomplete scans and recoverable Trash separate.
An archived workspace must pass a test restore before it counts as recoverable.
No automatic data collection is required. Run the [synthetic planning
check](CONTRIBUTING.md) to exercise a shortfall and three common exclusions.

The [CLI recovery workflow](docs/workspace-recovery.md) now supports
detached checkpoints, independent test restores and interactive hibernation
of eligible build output. In-app Trash restore and support for more Git
layouts are separate work. [Arabic instructions](docs/guide-ar.md) cover
the current English interface.

## Product experiments

These are proposed tests. No user outcomes, sales or release dates are assumed.

* **First use.** Give developers and non-developers the same synthetic disk
  and a goal larger than the available candidates. Record time to a reviewed
  plan, abandoned steps and whether participants can explain the shortfall.
  Repeat with keyboard-only navigation, at 200% scaling and with mixed Arabic
  and English filenames. Treat a mistaken belief that Trash already released
  space as a failure to explain the result.
* **Workspace recovery.** Test a locked, dirty linked worktree with ignored
  notes and a detached commit. Require a restore to a separate directory with
  matching Git state, files and links before offering hibernation. Leave the
  original intact throughout rehearsal.
* **Trust and distribution.** Verify the installer, signature, upgrade, rollback
  and portable build on a clean Windows account. Track which step prevented
  first use. Publish package-manager instructions only for packages tested
  through that channel.
* **Community.** Collect synthetic counterexamples through the storage rule
  form. Require a marker, rebuild guidance and a false-positive regression
  before a rule can enter planning.
* **Support and funding.** Test demand for managed rollout and support with
  teams already using the local CLI. Ask for a concrete deployment requirement
  and a pilot commitment. Keep local scanning, verified accounting, privacy
  safeguards and recovery available to individual users. No pricing or paid
  service has been introduced.

## Phase 1 — disk data for people and tools

* Native Windows metadata scanner with concurrent batched enumeration.
* Explicit logical, unique and filesystem-reported allocation accounting.
* CLI table, JSON and JSONL output; cancellation and partial results.
* Local stdio MCP server with scoped roots and paginated snapshot queries.
* Windows correctness tests, black-box MCP acceptance, repeatable benchmarks and CI.

## Phase 2 — native GPU desktop and reclaim (first release done)

* Done: separate `rilldisk-desktop` crate on egui + wgpu; drive picker, live
  progress, cancellation, issues view.
* Done: virtualized tree, GPU squarified treemap with zoom and breadcrumbs,
  largest files, file types, search, keyboard navigation, copy path/command.
* Done: shared reclaim engine (worktrees, orphaned agent worktrees, build output,
  dependencies, caches) in core, CLI (`rilldisk reclaim`) and MCP
  (`find_reclaimable`, `file_types`).
* Done: name-only entry storage and a compact child index (about half the memory).
* Next: accessibility audit (screen-reader labels for custom-painted views), DPI
  and RTL path rendering checks, frame-time and memory profiling at 20M+ entries,
  persistent scan history and faster incremental comparisons.

## Phase 3 — qualify the fast NTFS path (first version done)

* Done: read-only bulk MFT backend (`ntfs-mft`), used by `--backend auto` for whole
  NTFS volumes when elevated, with fallback to the directory walk; handle-relative
  NT directory walk otherwise ([PERFORMANCE.md](docs/PERFORMANCE.md)).
* Done: synthetic NTFS image and fixtures for hard links (incl. extension
  records), resident data, sparse and WOF-compressed files, long paths; a
  benchmark gate that compares every backend against a measured truth on CI.
* Next: measure the MFT on large real drives (20M+ files) elevated, cold and
  warm; alternate streams; concurrently changing volumes.
* Compare counts and accounting before comparing speed with other analyzers.
* USN incremental refresh after correctness and recovery behavior are accepted.

## Phase 4 — reviewed actions and portability

* Done: removal of selected reclaim candidates with explicit approval,
  Recycle-Bin-first execution, protected paths, live path revalidation and
  per-item results ([proposal](docs/proposals/cleanup.md)).
* Next: capture directory identity during the scan, before candidate analysis, and
  restore from the Trash inside RillDisk.
* Separate capability for mutation; the read-only MCP remains the default.
* macOS/Linux distribution (the native Unix scanner, CLI, MCP and desktop already
  build and pass CI), plus measured macOS performance.

No guaranteed scan-time promises, unattended deletion or auto-elevation are part
of phase one. Open a focused issue for proposals; measurements drive priorities.
