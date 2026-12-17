// SPDX-License-Identifier: AGPL-3.0-only
//! Optional positive evidence of workspace use. Absence never means idle.
use crate::{ReclaimReport, cleanup::Guard};
use std::io;

#[derive(serde::Serialize)]
pub struct Activity {
    pub running_in_candidates: Vec<usize>,
    pub uninspected_processes: usize,
}

/// The only exported identifiers refer to the caller's existing scan.
#[cfg(windows)]
pub fn check(report: &mut ReclaimReport, mut guard: Option<&mut Guard>) -> io::Result<Activity> {
    use std::{collections::HashSet, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::K32EnumProcesses,
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
    };
    let mut pids = vec![0u32; 1024];
    loop {
        let mut used = 0;
        let capacity = std::mem::size_of_val(&pids[..]) as u32;
        // SAFETY: the writable buffer spans capacity bytes and used is a valid output.
        if unsafe { K32EnumProcesses(pids.as_mut_ptr(), capacity, &mut used) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if used < capacity {
            pids.truncate(used as usize / size_of::<u32>());
            break;
        }
        if pids.len() >= 1 << 20 {
            return Err(io::Error::other("Process list too large"));
        }
        pids.resize(pids.len() * 2, 0);
    }
    let mut missed = 0;
    let mut folders = HashSet::new();
    // The scanner canonicalizes the root. Process images can use a short
    // path, a drive alias or a junction, notably in a runner's temp folder.
    let mut record = |path: PathBuf| {
        let resolved = path.canonicalize().ok().map(crate::simplify);
        for spelling in [Some(path), resolved].into_iter().flatten() {
            for dir in spelling.ancestors().skip(1) {
                if !folders.insert(dir.to_string_lossy().to_lowercase()) {
                    break;
                }
            }
        }
    };
    record(crate::simplify(std::env::current_exe()?));
    let mut buffer = vec![0u16; 32768];
    for pid in pids.into_iter().filter(|&id| id != 0) {
        // SAFETY: no inherited handles. Query only a successfully opened process,
        // bound the output by buffer length and release the handle on both outcomes.
        let mut len = buffer.len() as u32;
        let success = unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                missed += 1;
                continue;
            }
            let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            ok != 0
        };
        if !success {
            missed += 1;
            continue;
        }
        let path = crate::simplify(PathBuf::from(OsString::from_wide(&buffer[..len as usize])));
        record(path);
    }
    let mut running = Vec::new();
    for c in &mut report.candidates {
        if folders.contains(&c.path.to_string_lossy().to_lowercase()) {
            running.push(c.entry_id);
            if let Some(guard) = guard.as_deref_mut() {
                guard.protect_tree(&c.path, "a folder with a running executable");
            }
            c.suggested_action = "Keep this folder. A program is running from it.".into();
            if let Some(git) = &mut c.git {
                git.next_step = crate::git::NextStep::Keep;
                git.suggested_action.clone_from(&c.suggested_action);
            }
        }
    }
    Ok(Activity {
        running_in_candidates: running,
        uninspected_processes: missed,
    })
}

#[cfg(not(windows))]
pub fn check(_: &mut ReclaimReport, _: Option<&mut Guard>) -> io::Result<Activity> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Executable location checks require Windows",
    ))
}
