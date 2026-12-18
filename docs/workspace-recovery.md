# Keep work before reclaiming space

Use this workflow on a trusted Git workspace with local files. Stop builds,
editors and agents first. Put the two copies on a different volume with
enough free space. Each includes ignored files, untracked files, the Git
index and **the entire local object store**. This can include secrets and
unrelated history. Use a private destination. Keep the receipt separately.

## Create and test a checkpoint

Use three distinct directories. The two destinations must be new. Their
parents must already exist. In PowerShell, check each exit code before
continuing.

```powershell
$project = 'D:\work\demo'
$backup = 'E:\private\demo-checkpoint'
$trial = 'E:\private\demo-restored'
$result = rilldisk checkpoint $project $backup --read-contents | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or !$result.sha256) { throw 'Keep the original' }
$receipt = $result.sha256
rilldisk restore $backup $trial --read-contents --receipt $receipt
if ($LASTEXITCODE -ne 0) { throw 'Restore failed. Keep the original' }
rilldisk hibernate $project --checkpoint $backup --restored $trial --receipt $receipt --read-contents
```

The last command previews ignored, untracked build output idle for at least
14 days. Inspect the restored checkout and compare its staged changes,
working files and commit with the source. Avoid refreshing the Git index in
**all three locations** (source, checkpoint and restored checkout). Even
`git status` can rewrite the index without changing file contents. Use
`git --no-optional-locks status` for inspection and keep editors closed.
An index change invalidates the receipt and stops hibernation. Keep the
original and repeat with fresh destinations if needed.

To request an interactive review, add `--move-to-trash` to the preview.
On Windows, also pass `--check-processes` to allow RillDisk to look up
running programs' executable paths before planning and again after
confirmation. The preview reports `process_check.uninspected_processes`
when requested and `process_check: null` when skipped. Interactive review
reports the count before and after confirmation. Even a count of zero
cannot establish inactivity, so stop active work first.

The confirmation lists every selected path. The command verifies the three
trees again before passing the selection to core cleanup. It has no permanent
or unattended mode. It leaves the checkout and both recovery copies in place.
Trash can still occupy the original volume. Build outputs must be rebuilt
using the project's normal tools when work resumes.

## What the copy preserves

The new checkout is detached at the original commit. The copy preserves
primary file bytes and Git staging, including cases where a staged version
differs from the working file. It omits remotes, hooks, Git config, branches,
locks and reflogs. On Unix the receipt includes ordinary read, write and
execute permissions for files and nested directories. The new root stays
private. Older Unix receipts without directory modes require a fresh
checkpoint. Keep the original repository. Verify on the same platform.
The default limit is 10 GiB per copy. Use the same `--max-size` on all three
commands if you change it.

This is not a complete backup of a drive. Do not rely on it for ACLs,
alternate data streams, extended attributes, timestamps, hard link relationships
or other filesystem metadata. Symlinks, junctions, submodules, shallow or
split-index layouts, incomplete Git state and some specialized repositories
are unsupported. RillDisk also refuses a Git administration directory
inside the working tree outside `.git`, such as a separate Git directory
named `target`. An error can leave a partial destination. Never treat a
partial directory as a backup. A receipt checks consistency and cannot prove
who created a copy. [Detailed scope](proposals/workspace-recovery.md).
