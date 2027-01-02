//! Module: src/engine/journal
//! 
//! Journaled write to `.part` files: write byte ranges, sync, and atomic finalization.
//! On completion, verify integrity (e.g., SHA-1/hash) and rename `*.part` → final file.
//! All writes go through this module to ensure crash‑safe state.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A crash-safe writer for a single `*.part` file.
///
/// Bytes are written at absolute offsets (so a resumed transfer can continue
/// exactly where the previous one stopped). The set of written byte ranges is
/// tracked and merged, `sync()` flushes to disk, and `finalize()` atomically
/// renames the `.part` file over the destination.
pub struct PartFile {
    /// Path of the underlying `.part` file.
    path: PathBuf,
    /// Open file handle positioned by [`PartFile::write_at`].
    file: File,
    /// Written byte ranges as merged, sorted, non-overlapping inclusive
    /// `(start, end)` pairs.
    written: Vec<(u64, u64)>,
}

impl PartFile {
    /// Open (or create) a `.part` file at `path`, creating parent directories.
    ///
    /// Any bytes already present (from an earlier run) are treated as written,
    /// so [`PartFile::contiguous_len`] reports the safe resume offset.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;

        let existing = file.metadata()?.len();
        let mut written = Vec::new();
        if existing > 0 {
            written.push((0, existing - 1));
        }

        Ok(Self {
            path,
            file,
            written,
        })
    }

    /// Path of the underlying `.part` file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write `bytes` at absolute `offset` and record the range as written.
    pub fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(bytes)?;
        self.record(offset, bytes.len() as u64);
        Ok(())
    }

    /// Merge `[offset, offset+len)` into the written-range set.
    fn record(&mut self, offset: u64, len: u64) {
        let end = offset.saturating_add(len).saturating_sub(1);
        self.written.push((offset, end));
        self.written.sort_unstable();

        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.written.len());
        for &(start, end) in &self.written {
            match merged.last_mut() {
                // Overlapping *or* adjacent ranges collapse into one.
                Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        self.written = merged;
    }

    /// Number of bytes written contiguously from offset 0.
    ///
    /// This is the safe resume offset: everything below it is on disk.
    pub fn contiguous_len(&self) -> u64 {
        match self.written.first() {
            Some(&(0, end)) => end.saturating_add(1),
            _ => 0,
        }
    }

    /// Total number of distinct bytes written across all ranges.
    pub fn bytes_written(&self) -> u64 {
        self.written.iter().map(|&(start, end)| end - start + 1).sum()
    }

    /// Whether `offset` has already been written.
    pub fn is_written(&self, offset: u64) -> bool {
        self.written.iter().any(|&(start, end)| offset >= start && offset <= end)
    }

    /// Flush written bytes to disk (`fsync`).
    pub fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }

    /// Sync and atomically rename `*.part` → `dest`.
    ///
    /// Consumes the writer so no further writes can race the rename.
    pub fn finalize(self, dest: impl AsRef<Path>) -> io::Result<()> {
        let PartFile { path, file, .. } = self;
        file.sync_all()?;
        // Close before renaming so Windows will let us replace an existing dest.
        drop(file);
        std::fs::rename(&path, dest.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_part(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("dtray_journal_{}_{}", name, std::process::id()))
            .join("file.part")
    }

    #[test]
    fn writes_at_offsets_and_tracks_contiguous_len() {
        let path = temp_part("offsets");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        let mut part = PartFile::open(&path).unwrap();
        assert_eq!(part.contiguous_len(), 0);

        part.write_at(0, b"hello").unwrap();
        assert_eq!(part.contiguous_len(), 5);

        // A write past a gap does not extend the contiguous prefix.
        part.write_at(10, b"xyz").unwrap();
        assert_eq!(part.contiguous_len(), 5);
        assert_eq!(part.bytes_written(), 8);

        // Filling the gap merges the ranges.
        part.write_at(5, b"12345").unwrap();
        assert_eq!(part.contiguous_len(), 13);
        assert_eq!(part.bytes_written(), 13);
        assert!(part.is_written(12));
        assert!(!part.is_written(13));

        part.sync().unwrap();
        part.finalize(path.with_extension("bin")).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read(path.with_extension("bin")).unwrap(), b"hello12345xyz");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reopening_existing_part_resumes_from_its_length() {
        let path = temp_part("reopen");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        {
            let mut part = PartFile::open(&path).unwrap();
            part.write_at(0, &[7u8; 100]).unwrap();
            part.sync().unwrap();
        }

        let reopened = PartFile::open(&path).unwrap();
        assert_eq!(reopened.contiguous_len(), 100);
        assert_eq!(reopened.bytes_written(), 100);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
