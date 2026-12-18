# Local workspace recovery

These CLI commands require explicit opt-in. Scanning, cleanup and MCP never
invoke them. No removal, source index writes, reference changes, Git fetch,
hooks or shell commands are part of recovery.

* checkpoint copies a trusted local Git workspace to a new destination outside
  its source and Git data directories. Include ignored and untracked files.
  Copy the actual index and local Git object store. Build a detached checkout
  at the exact commit without copying hooks, credentials, remotes or config.
  All objects can include sensitive history from other branches. The caller
  chooses a private destination with sufficient space and a byte budget.
* Use fixed read-only Git calls to locate metadata, identify HEAD and verify
  connectivity. Disable lazy fetch. Reject unsupported Git layouts, links,
  reparse points, special files, in-progress operations and missing objects.
  Copy primary streams and Unix permissions. This is a developer workspace
  copy, not an image preserving ACLs, alternate streams, hard link topology,
  extended attributes, empty Git refs, branch associations or timestamps.
* Check a deterministic SHA-256 fingerprint of the source and copy, including
  file names, lengths, contents, index and object database. Recheck the source.
  A trusted receipt must be kept separately. Restore repeats the checks with
  that receipt before creating a new checkout. Never overwrite paths, follow
  an archived manifest path, or remove partial output on failure.
* Work only with trusted, quiescent directories on a local filesystem. Other
  writers can still race a check. Refuse a mismatch. A checkpoint is only a
  copy until a second restore succeeds. No automatic removal follows.
* An optional owner report accepts a caller-supplied JSON export with absolute
  workspace roots and client names. Never open client databases or messages.
  Treat a declared workspace as active. A missing declaration proves nothing.
* A CLI history directory contains only caller-requested top-level baselines.
  Write new files exclusively, use bounded imports and never delete history
  automatically. Treat names and sizes as sensitive.
* Virtual disk inventory reads only host metadata. Optional engine reports
  come from explicit local export files. Never mount, compact or delete disks,
  invoke a daemon, or infer disposable guest data from host allocation.
