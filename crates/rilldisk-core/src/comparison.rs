// SPDX-License-Identifier: AGPL-3.0-only
//! Explicitly requested file reads. Never called by scanning, cleanup or MCP.
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    time::SystemTime,
};

/// Open only explicitly selected files. Reject final symlinks and device
/// files before reading, including replacements between inspection and open.
pub fn open_regular(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::{fs, io};
    fn check(meta: fs::Metadata) -> io::Result<()> {
        if !meta.is_file() {
            return Err(io::Error::other("Expected a regular file"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
            };
            if meta.file_attributes()
                & (FILE_ATTRIBUTE_REPARSE_POINT
                    | FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN)
                != 0
            {
                return Err(io::Error::other(
                    "Cannot open a reparse point or offline file",
                ));
            }
        }
        Ok(())
    }
    check(fs::symlink_metadata(path)?)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    check(file.metadata()?)?;
    Ok(file)
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    #[cfg(windows)]
    id: crate::cleanup::FolderId,
    #[cfg(unix)]
    id: (u64, u64),
    size: u64,
    modified: SystemTime,
}

fn stamp(file: &File) -> io::Result<Stamp> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Stamp {
        #[cfg(windows)]
        id: crate::cleanup::windows_identity(file)
            .ok_or_else(|| io::Error::other("Cannot identify file"))?,
        #[cfg(unix)]
        id: (meta.dev(), meta.ino()),
        size: meta.len(),
        modified: meta.modified()?,
    })
}

#[derive(serde::Serialize, Debug)]
pub struct Comparison {
    pub same_file: bool,
    pub equal_contents: bool,
    pub left_bytes: u64,
    pub right_bytes: u64,
}

pub(crate) fn require_eof(input: &mut impl Read) -> io::Result<()> {
    if input.read(&mut [0])? != 0 {
        return Err(io::Error::other(
            "File contains data beyond its reported length",
        ));
    }
    Ok(())
}

/// Compare two caller-selected primary streams without retaining file contents.
pub fn verify_pair(left: &Path, right: &Path) -> io::Result<Comparison> {
    let mut a = open_regular(left)?;
    let mut b = open_regular(right)?;
    let first = stamp(&a)?;
    let second = stamp(&b)?;
    let mut equal = true;
    const BLOCK: usize = 64 * 1024;
    let mut x = vec![0; BLOCK];
    let mut y = vec![0; BLOCK];
    let mut remaining = first.size.min(second.size);
    while remaining > 0 {
        let n = remaining.min(BLOCK as u64) as usize;
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            equal = false;
            break;
        }
        remaining -= n as u64;
    }
    // When the common prefix matches, verify the boundary on both streams.
    // A virtual file can report zero length and still yield data.
    if equal {
        match first.size.cmp(&second.size) {
            std::cmp::Ordering::Equal => {
                require_eof(&mut a)?;
                require_eof(&mut b)?;
            }
            std::cmp::Ordering::Less => {
                require_eof(&mut a)?;
                b.read_exact(&mut [0])?;
                equal = false;
            }
            std::cmp::Ordering::Greater => {
                require_eof(&mut b)?;
                a.read_exact(&mut [0])?;
                equal = false;
            }
        }
    }
    for (path, file, expected) in [(left, &a, &first), (right, &b, &second)] {
        if stamp(file)? != *expected || stamp(&open_regular(path)?)? != *expected {
            return Err(io::Error::other(
                "File changed during comparison. Try again.",
            ));
        }
    }
    Ok(Comparison {
        same_file: first.id == second.id,
        equal_contents: equal,
        left_bytes: first.size,
        right_bytes: second.size,
    })
}
