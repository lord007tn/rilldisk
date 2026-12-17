// SPDX-License-Identifier: AGPL-3.0-only
//! Explicit filters for interactive searches. Plain text remains a substring.
use crate::{EntryKind, Snapshot};
use std::path::Path;

#[derive(Default)]
pub struct Filter {
    text: String,
    extension: Option<String>,
    folder: Option<String>,
    larger_than: Option<u64>,
    newer_than: Option<u64>,
}

impl Filter {
    pub fn parse(input: &str, now_ms: u64) -> Self {
        let lower = input.to_lowercase();
        let mut filter = Self::default();
        let mut words = Vec::new();
        for term in lower.split_whitespace() {
            if let Some(ext) = term.strip_prefix("type:").filter(|s| !s.is_empty()) {
                filter.extension = Some(ext.trim_start_matches('.').to_owned());
            } else if let Some(folder) = term.strip_prefix("folder:").filter(|s| !s.is_empty()) {
                filter.folder = Some(folder.to_owned());
            } else if let Some(size) = term
                .strip_prefix("size:>")
                .and_then(|size| parse_size(size).ok())
            {
                filter.larger_than = Some(size);
            } else if let Some(age) = term
                .strip_prefix("modified:<")
                .and_then(|s| s.strip_suffix('d'))
                .and_then(|s| s.parse::<u64>().ok())
            {
                filter.newer_than = Some(now_ms.saturating_sub(age.saturating_mul(86_400_000)));
            } else {
                words.push(term);
            }
        }
        filter.text = if filter.extension.is_none()
            && filter.folder.is_none()
            && filter.larger_than.is_none()
            && filter.newer_than.is_none()
        {
            lower
        } else {
            words.join(" ")
        };
        filter
    }

    /// Keep memory proportional to the requested page even on a drive-wide match.
    pub fn largest(&self, s: &Snapshot, limit: usize) -> (usize, Vec<usize>) {
        use std::{cmp::Reverse, collections::BinaryHeap};
        let mut heap = BinaryHeap::new();
        let mut count = 0;
        for entry in s.entries.iter().skip(1) {
            if !self.matches(s, entry.id) {
                continue;
            }
            count += 1;
            let item = Reverse((entry.logical_bytes, Reverse(entry.id)));
            if heap.len() < limit {
                heap.push(item);
            } else if let Some(mut smallest) = heap.peek_mut()
                && item < *smallest
            {
                *smallest = item;
            }
        }
        let entries = heap
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((_, Reverse(id)))| id)
            .collect();
        (count, entries)
    }

    pub fn matches(&self, s: &Snapshot, id: usize) -> bool {
        let e = &s.entries[id];
        if self.larger_than.is_some_and(|n| e.logical_bytes <= n)
            || self
                .newer_than
                .is_some_and(|t| e.modified_unix_ms.is_none_or(|m| m <= t))
        {
            return false;
        }
        if let Some(ext) = &self.extension {
            if e.kind != EntryKind::File {
                return false;
            }
            let suffix = Path::new(&e.name)
                .extension()
                .unwrap_or_default()
                .to_string_lossy();
            let ok = match ext.as_str() {
                "video" => ["mp4", "mkv", "avi", "webm", "mov", "m4v"]
                    .iter()
                    .any(|v| suffix.eq_ignore_ascii_case(v)),
                "vm" => ["vhd", "vhdx", "vmdk", "qcow2", "vdi"]
                    .iter()
                    .any(|v| suffix.eq_ignore_ascii_case(v)),
                "model" => ["gguf", "safetensors", "onnx"]
                    .iter()
                    .any(|v| suffix.eq_ignore_ascii_case(v)),
                _ => suffix.to_lowercase() == *ext,
            };
            if !ok {
                return false;
            }
        }
        if !self.text.is_empty() && !s.name(id).to_lowercase().contains(&self.text) {
            return false;
        }
        self.folder.as_ref().is_none_or(|folder| {
            s.path(id)
                .parent()
                .is_some_and(|p| p.to_string_lossy().to_lowercase().contains(folder))
        })
    }
}

pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number
        .parse()
        .map_err(|_| format!("invalid size: {text}"))?;
    let multiplier: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        other => return Err(format!("unknown size unit: {other}")),
    };
    Ok((number * multiplier as f64) as u64)
}
