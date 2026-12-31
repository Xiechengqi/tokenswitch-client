//! A private, fully synced copy for both backup creation and restore staging.
//! The caller checks the WAL, validates the path and syncs the parent directory.
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use anyhow::ensure;

pub(super) fn stage(
    source: &Path,
    destination: &Path,
    manifest_size: Option<u64>,
) -> anyhow::Result<u64> {
    let mut read = OpenOptions::new();
    read.read(true);
    let mut write = OpenOptions::new();
    write.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        read.custom_flags(libc::O_NOFOLLOW);
        write.mode(0o600);
    }
    let input = read.open(source)?;
    let metadata = input.metadata()?;
    ensure!(metadata.is_file(), "invalid backup source");
    let size = metadata.len();
    if let Some(expected) = manifest_size {
        ensure!(
            size == expected,
            "backup file size mismatch: manifest={expected}, actual={size}"
        );
    }
    let mut output = write.open(destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(target_os = "linux")]
    let chunk = crate::infra::resources::backup_copy_chunk(size);
    #[cfg(not(target_os = "linux"))]
    let chunk = None;
    copy_exact(&input, &mut output, size, chunk)?;
    output.sync_all()?;
    ensure!(
        output.metadata()?.len() == size,
        "unexpected staged file length"
    );
    #[cfg(target_os = "linux")]
    if chunk.is_some() {
        release(&output, 0, size);
    }
    Ok(size)
}

fn copy_exact(
    input: &File,
    output: &mut File,
    size: u64,
    chunk: Option<u64>,
) -> anyhow::Result<()> {
    let mut offset = 0;
    loop {
        // Probe one byte beyond the declared end, including when the
        // file ends on a chunk boundary. Never follow a growing input.
        let remaining = size - offset;
        let limit = remaining.saturating_add(1).min(chunk.unwrap_or(u64::MAX));
        ensure!(limit != 0, "invalid copy chunk");
        let n = io::copy(&mut input.take(limit), output)?;
        ensure!(n <= remaining, "backup file changed during staging");
        #[cfg(target_os = "linux")]
        if chunk.is_some() && n > 0 {
            release(input, offset, n);
        }
        offset += n;
        if n < limit {
            ensure!(offset == size, "backup file changed during staging");
            return Ok(());
        }
    }
}

/// Reads a file of a known size without keeping large ones in the page cache.
pub(super) struct Reader {
    file: File,
    offset: u64,
    #[cfg(target_os = "linux")]
    chunk: Option<u64>,
    #[cfg(target_os = "linux")]
    released: u64,
}

impl Reader {
    pub(super) fn open(path: &Path, size: u64) -> anyhow::Result<Self> {
        let mut read = OpenOptions::new();
        read.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            read.custom_flags(libc::O_NOFOLLOW);
        }
        let file = read.open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() == size,
            "backup file does not match its manifest"
        );
        Ok(Self {
            file,
            offset: 0,
            #[cfg(target_os = "linux")]
            chunk: crate::infra::resources::backup_copy_chunk(size),
            #[cfg(target_os = "linux")]
            released: 0,
        })
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(out)?;
        self.offset += read as u64;
        #[cfg(target_os = "linux")]
        if self
            .chunk
            .is_some_and(|chunk| self.offset - self.released >= chunk)
        {
            release(&self.file, self.released, self.offset - self.released);
            self.released = self.offset;
        }
        Ok(read)
    }
}

/// Make written data durable, then let the kernel drop it from the page cache.
pub(super) fn flush(file: &File) -> io::Result<()> {
    file.sync_all()?;
    #[cfg(target_os = "linux")]
    release(file, 0, file.metadata()?.len());
    Ok(())
}

#[cfg(target_os = "linux")]
fn release(file: &File, offset: u64, length: u64) {
    use std::os::fd::AsRawFd;
    let (Ok(start), Ok(len)) = (libc::off_t::try_from(offset), libc::off_t::try_from(length))
    else {
        return;
    };
    // SAFETY: the borrowed file owns this descriptor throughout the call.
    // This is a cache hint only. No correctness property depends on it.
    unsafe { libc::posix_fadvise(file.as_raw_fd(), start, len, libc::POSIX_FADV_DONTNEED) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_copies_check_both_sides_of_the_boundary() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(super::super::generate_backup_id());
        std::fs::create_dir(&dir)?;
        let source = dir.join("source");
        let target = dir.join("target");
        for n in [0_u64, 1, 4095, 4096, 4097, 8192, 12345] {
            let bytes: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
            std::fs::write(&source, &bytes)?;
            for chunk in [None, Some(4096)] {
                for expected in [Some(n), Some(n + 1), n.checked_sub(1)]
                    .into_iter()
                    .flatten()
                {
                    let mut output = File::create(&target)?;
                    let copied = copy_exact(&File::open(&source)?, &mut output, expected, chunk);
                    assert_eq!(copied.is_ok(), n == expected);
                    if copied.is_ok() {
                        assert_eq!(std::fs::read(&target)?, bytes);
                    }
                    assert!(output.metadata()?.len() <= expected + 1);
                }
            }
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn stage_preserves_existing_files_and_rejects_incorrect_sizes() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(super::super::generate_backup_id());
        std::fs::create_dir(&dir)?;
        let source = dir.join("source");
        let target = dir.join("target");
        std::fs::write(&source, b"original")?;
        assert!(stage(&source, &target, Some(7)).is_err());
        assert!(!target.exists());
        assert_eq!(stage(&source, &target, Some(8))?, 8);
        std::fs::write(&source, b"modified")?;
        assert!(stage(&source, &target, None).is_err());
        assert_eq!(std::fs::read(&target)?, b"original");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
