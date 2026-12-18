# Local storage insights

The planner is read-only. Estimates refer to entries in one scan. External links, restricted paths, skipped mounts, snapshots, concurrent writes and Trash can change what is released. Additional shared allocation is conditional on removing every link. Keep it outside the requested target. Never propose a partial scan, a review item, an ancestor of a review item, or an undated item. The user must still inspect the normal confirmation before any removal. All changes continue through core cleanup.

## Explicit baseline import

Only the CLI compare command may read user-supplied baselines. Accept up to 64 regular files totaling at most 16 MiB, reject final links, and parse JSON only. Require complete summaries in chronological order for the same root. Compare folder sizes against the oldest summary and calculate median growth across pairs at least a day apart. The input provides numbers for comparison only. Never follow a path stored in the file or derive removal targets from it. Baselines contain a root path and immediate directory names and sizes. Keep them private. The desktop keeps a baseline in memory only. MCP cannot open a baseline or write one.

## Explicit two-file comparison

The CLI may compare two individual paths only when the caller explicitly passes
`verify-pair` and `--read-contents`. This command runs independently of scanning.
No directory recursion, wildcards, elevated privileges, background work, MCP
access, deletion or saved hashes. Accept regular files only. Reject final links,
Windows reparse points and files marked for offline recall. The caller selects
both paths and trusts their parent directories. A path can be on a mounted
volume. Opening it can produce I/O or change its access time.

Use a bounded buffer and compare the primary streams byte for byte. Report
whether the names identify the same file separately. Recheck identity, length
and modification time on the handles and paths before returning a verdict.
Stop on errors or changes. Concurrent writes that preserve metadata can escape
detection. This is neither a snapshot nor a comparison of security attributes,
alternate streams or other metadata. A match grants no permission to remove
either file and conveys no estimate of recoverable space.

The desktop may use the same comparison for a pair shown in Plan & compare.
Discovery uses only metadata. Show both paths before offering a separate
button to read and compare their contents. Never start a comparison on a
scan, automatically advance to a new pair or suggest removal from a match.
The Windows executable check is also available through an explicit planning
checkbox. It applies to that preview only.

## Workspaces

The existing read-only Git status check also requests ignored entries. An ignored item blocks checked worktree removal even when it resembles generated output. Never infer an open thread from a directory name or infer inactivity from an absent process. Generated folders can be reviewed separately. A plan is not an archive or a backup.

## Windows executable locations

Only a checked desktop option or an explicit CLI request with --check-processes may enumerate process IDs
and query executable locations with limited query rights. Check candidate
folders against the parents of running executables. Keep matching worktrees
and their generated folders out of that plan. Never report process names,
IDs or unrelated paths. Report how many processes could not be inspected.
Do not query command lines, memory, open files, conversations or network
services. A miss is inconclusive. A shell or editor can live outside the
workspace it uses. This snapshot neither establishes ownership nor changes
the cleanup command or its safeguards.

## Future capabilities requiring separate implementation and verification

- Client integration must explicitly opt into a supported local ownership source. Treat unknown owners as unresolved. Do not read conversations, credentials, or unrelated databases.
- Any archive needs a destination outside the selected tree, explicit content-read consent, preservation of staged, unstaged and ignored data, and a successful test restore before claiming recovery. Never alter the real Git index.
- Container inspection requires explicit access to the engine and a clear view of mounts and persistent volumes. Never infer disposable data from virtual disk size.
- No new network, scheduled runs, telemetry or shell access.
