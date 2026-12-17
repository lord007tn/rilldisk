# Local storage insights

The planner is read-only. Estimates refer to entries in one scan. External links, restricted paths, skipped mounts, snapshots, concurrent writes and Trash can change what is released. Additional shared allocation is conditional on removing every link. Keep it outside the requested target. Never propose a partial scan, a review item, an ancestor of a review item, or an undated item. The user must still inspect the normal confirmation before any removal. All changes continue through core cleanup.

## Explicit baseline import

Only the CLI compare command may read a user-supplied baseline file. Accept a regular file up to 16 MiB, reject links, and parse JSON only. The input provides numbers for comparison only. Never follow a path stored in the file or derive removal targets from it. Baselines contain a root path and immediate directory names and sizes. Keep them private. The desktop keeps a baseline in memory only. MCP cannot open a baseline or write one.

## Workspaces

The existing read-only Git status check also requests ignored entries. An ignored item blocks checked worktree removal even when it resembles generated output. Never infer an open thread from a directory name or infer inactivity from an absent process. Generated folders can be reviewed separately. A plan is not an archive or a backup.

## Future capabilities requiring separate implementation and verification

- Client integration must explicitly opt into a supported local ownership source. Treat unknown owners as unresolved. Do not read conversations, credentials, or unrelated databases.
- Any archive needs a destination outside the selected tree, explicit content-read consent, preservation of staged, unstaged and ignored data, and a successful test restore before claiming recovery. Never alter the real Git index.
- Container inspection requires explicit access to the engine and a clear view of mounts and persistent volumes. Never infer disposable data from virtual disk size.
- Duplicate review currently compares metadata only. Reading or hashing contents requires explicit selection and identity revalidation.
- No new network, scheduled runs, telemetry or shell access.
