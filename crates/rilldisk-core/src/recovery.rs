// SPDX-License-Identifier: AGPL-3.0-only
//! Additive recovery for trusted, quiescent Git workspaces. No source writes.
use crate::{cleanup::within, comparison::open_regular, git, simplify};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub sha256: String,
    pub commit: String,
    pub files: u64,
    pub bytes: u64,
    pub restored: bool,
}

struct Workspace {
    root: PathBuf,
    admin: PathBuf,
    common: PathBuf,
    commit: String,
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let text = git::run(root, args).map_err(anyhow::Error::msg)?;
    // Git writes one LF. Additional line breaks may be path characters.
    let value = text.strip_suffix('\n').unwrap_or(&text);
    ensure!(
        !value.contains(['\r', '\n', '\u{fffd}']),
        "Unsupported Git path"
    );
    Ok(value.to_string())
}

fn plain(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() || meta.is_file(),
        "Unsupported link or special file at {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse point at {}",
            path.display()
        );
    }
    Ok(meta)
}

fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn git_path(root: &Path, what: &str) -> Result<PathBuf> {
    let path = PathBuf::from(git_text(
        root,
        &["rev-parse", "--path-format=absolute", what],
    )?);
    ensure!(path.is_absolute(), "Expected an absolute Git path");
    Ok(simplify(path.canonicalize()?))
}

impl Workspace {
    fn inspect(path: &Path, standalone: bool) -> Result<Self> {
        ensure!(plain(path)?.is_dir(), "Expected a directory");
        let root = simplify(path.canonicalize()?);
        let marker = root.join(".git");
        plain(&marker)?;
        ensure!(
            git_path(&root, "--show-toplevel")? == root,
            "Select the workspace root"
        );
        let admin = git_path(&root, "--git-dir")?;
        let common = git_path(&root, "--git-common-dir")?;
        // The copy skips .git. Never copy an embedded alternative Git directory
        // as ordinary workspace data (it may contain hooks and private config).
        for dir in [&admin, &common] {
            ensure!(
                !within(dir, &root) || within(dir, &marker),
                "Git administration data inside the working tree outside .git is unsupported"
            );
        }
        if standalone {
            ensure!(
                admin == marker && common == admin && absent(&marker.join("config"))?,
                "Expected an independent checkpoint"
            );
        }
        for (base, names) in [
            (
                &admin,
                &[
                    "index.lock",
                    "MERGE_HEAD",
                    "rebase-apply",
                    "rebase-merge",
                    "CHERRY_PICK_HEAD",
                    "REVERT_HEAD",
                    "sequencer",
                    "BISECT_START",
                    "info/sparse-checkout",
                ][..],
            ),
            (
                &common,
                &[
                    "objects/info/alternates",
                    "shallow",
                    "modules",
                    "info/grafts",
                ][..],
            ),
        ] {
            for name in names {
                ensure!(absent(&base.join(name))?, "Unsupported Git state: {name}");
            }
        }
        ensure!(
            git_text(&root, &["rev-parse", "--shared-index-path"])?.is_empty(),
            "Split index is unsupported"
        );
        let commit = git_text(&root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        ensure!(
            commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "Expected a SHA-1 Git repository with a commit"
        );
        Ok(Self {
            root,
            admin,
            common,
            commit,
        })
    }

    fn transfer(&self, dest: Option<&Path>, limit: u64, restored: bool) -> Result<Receipt> {
        let mut hash = Sha256::new();
        hash.update(b"RillDisk checkpoint v1\0");
        hash.update(self.commit.as_bytes());
        let mut bytes = 0u64;
        let mut files = 0;
        let mut queue = vec![
            (self.admin.join("index"), PathBuf::from(".git/index")),
            (self.common.join("objects"), PathBuf::from(".git/objects")),
            (self.root.clone(), PathBuf::new()),
        ];
        #[cfg(unix)]
        let mut directory_modes = Vec::new();
        let mut buf = vec![0; 128 * 1024];
        while let Some((src, relative)) = queue.pop() {
            let meta = plain(&src)?;
            let name = relative.to_str().context("Non-Unicode path in workspace")?;
            let target = dest.map(|d| d.join(&relative));
            hash.update([u8::from(meta.is_dir())]);
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            if meta.is_dir() {
                // The destination root stays private regardless of source mode.
                if !relative.as_os_str().is_empty() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
                        let mode = meta.permissions().mode() & 0o777;
                        hash.update(mode.to_le_bytes());
                        if let Some(path) = target {
                            fs::DirBuilder::new().mode(0o700).create(&path)?;
                            directory_modes.push((path, mode));
                        }
                    }
                    #[cfg(not(unix))]
                    if let Some(path) = target {
                        fs::create_dir(path)?;
                    }
                }
                let mut entries = fs::read_dir(&src)?.collect::<std::io::Result<Vec<_>>>()?;
                entries.sort_unstable_by_key(|e| e.file_name());
                for e in entries {
                    let part = e.file_name();
                    if part == ".git" && relative.as_os_str().is_empty() {
                        continue;
                    }
                    ensure!(
                        !part.eq_ignore_ascii_case(".git"),
                        "Nested Git metadata is unsupported"
                    );
                    queue.push((e.path(), relative.join(part)));
                }
                continue;
            }
            let mut input = open_regular(&src)?;
            let before = input.metadata()?;
            bytes = bytes
                .checked_add(before.len())
                .context("Workspace size overflow")?;
            ensure!(bytes <= limit, "Workspace exceeds --max-size");
            hash.update(before.len().to_le_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                hash.update((before.permissions().mode() & 0o777).to_le_bytes());
            }
            let mut output = target.map(fs::File::create_new).transpose()?;
            let mut remaining = before.len();
            while remaining > 0 {
                let n = remaining.min(buf.len() as u64) as usize;
                input.read_exact(&mut buf[..n])?;
                hash.update(&buf[..n]);
                if let Some(out) = &mut output {
                    out.write_all(&buf[..n])?;
                }
                remaining -= n as u64;
            }
            crate::comparison::require_eof(&mut input)?;
            let after = input.metadata()?;
            ensure!(
                after.len() == before.len() && after.modified()? == before.modified()?,
                "File changed during read"
            );
            if let Some(out) = output {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    out.set_permissions(fs::Permissions::from_mode(
                        before.permissions().mode() & 0o777,
                    ))?;
                }
                out.sync_all()?;
            }
            files += 1;
        }
        // Populate read-only trees first, then restrict children before parents.
        #[cfg(unix)]
        for (path, mode) in directory_modes.into_iter().rev() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        let sha256 = hash.finalize().iter().fold(String::new(), |mut s, byte| {
            use std::fmt::Write;
            write!(s, "{byte:02x}").unwrap();
            s
        });
        Ok(Receipt {
            sha256,
            commit: self.commit.clone(),
            files,
            bytes,
            restored,
        })
    }
}

/// With a receipt, verify the checkpoint before writing a restoration.
pub fn copy_workspace(
    source: &Path,
    destination: &Path,
    limit: u64,
    receipt: Option<&str>,
) -> Result<Receipt> {
    let restore = receipt.is_some();
    let workspace = Workspace::inspect(source, restore)?;
    let parent = destination.parent().context("Choose a new folder")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let dest = simplify(parent.canonicalize()?).join(
        destination
            .file_name()
            .context("Expected a new directory name")?,
    );
    ensure!(absent(&dest)?, "Destination already exists");
    for base in [&workspace.root, &workspace.admin, &workspace.common] {
        ensure!(
            !within(&dest, base),
            "Destination overlaps source or Git data"
        );
    }
    let expected = workspace.transfer(None, limit, restore)?;
    if let Some(digest) = receipt {
        ensure!(expected.sha256 == digest, "Checkpoint receipt mismatch");
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dest)?;
    let admin = dest.join(".git");
    fs::create_dir(&admin)?;
    fs::create_dir(admin.join("refs"))?;
    let mut head = fs::File::create_new(admin.join("HEAD"))?;
    writeln!(head, "{}", workspace.commit)?;
    head.sync_all()?;
    drop(head);
    ensure!(
        workspace.transfer(Some(&dest), limit, restore)? == expected,
        "Source changed during copy"
    );
    let copied = Workspace::inspect(&dest, true)?;
    ensure!(
        copied.transfer(None, limit, restore)? == expected,
        "Destination verification failed"
    );
    git::run(&dest, &["fsck", "--full", "--no-reflogs", "--no-dangling"])
        .map_err(anyhow::Error::msg)?;
    ensure!(
        Workspace::inspect(source, restore)?.transfer(None, limit, restore)? == expected,
        "Source changed. Keep the original."
    );
    Ok(expected)
}

/// Require a separate, intact test restore before allowing interactive hibernation.
pub fn verify_rehearsal(
    source: &Path,
    checkpoint: &Path,
    restored: &Path,
    receipt: &str,
    limit: u64,
) -> Result<()> {
    let original = Workspace::inspect(source, false)?;
    ensure!(
        absent(&original.admin.join("locked"))?,
        "Worktree is locked"
    );
    let backup = Workspace::inspect(checkpoint, true)?;
    let copy = Workspace::inspect(restored, true)?;
    for (a, b) in [
        (&original.root, &backup.root),
        (&original.root, &copy.root),
        (&backup.root, &copy.root),
    ] {
        ensure!(
            !within(a, b) && !within(b, a),
            "Recovery directories must be separate"
        );
    }
    for workspace in [backup, copy, original] {
        ensure!(
            workspace.transfer(None, limit, false)?.sha256 == receipt,
            "Workspace or recovery copy changed. Nothing was removed."
        );
    }
    Ok(())
}

/// Only an ignored build directory with no tracked entries is eligible.
pub fn ignored_build(root: &Path, candidate: &crate::Candidate) -> bool {
    if candidate.category != crate::Category::BuildOutput
        || candidate.safety == crate::Safety::Review
    {
        return false;
    }
    let Ok(relative) = candidate.path.strip_prefix(root) else {
        return false;
    };
    if relative
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return false;
    }
    let Some(path) = relative.to_str() else {
        return false;
    };
    // Resolve again on each eligibility check, including after confirmation.
    let Ok(real) = candidate.path.canonicalize().map(simplify) else {
        return false;
    };
    if !crate::cleanup::same(&real, &candidate.path) {
        return false;
    }
    for what in ["--git-dir", "--git-common-dir"] {
        let Ok(dir) = git_path(root, what) else {
            return false;
        };
        if within(&dir, &real) || within(&real, &dir) {
            return false;
        }
    }
    let path = format!("./{path}");
    git::run(root, &["check-ignore", "-q", "--", &path]).is_ok()
        && git::run(
            root,
            &[
                "--literal-pathspecs",
                "ls-files",
                "--cached",
                "-z",
                "--",
                &path,
            ],
        )
        .is_ok_and(|v| v.is_empty())
}
