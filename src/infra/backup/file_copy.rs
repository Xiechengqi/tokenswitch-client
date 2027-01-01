//! Private copies for both backup creation and restore staging. The caller
//! checks the WAL, validates paths and syncs staged side files and directories.
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

use anyhow::ensure;
use zstd::stream::{read::Decoder, write::Encoder};

use super::{BackupFile, COMPRESSED_DATABASE, DATABASE_FILE_NAME};

fn open_source(source: &Path) -> anyhow::Result<File> {
    ensure!(
        source.symlink_metadata()?.is_file(),
        "invalid backup source"
    );
    let mut read = OpenOptions::new();
    read.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        read.custom_flags(libc::O_NOFOLLOW);
    }
    let input = read.open(source)?;
    ensure!(input.metadata()?.is_file(), "invalid backup source");
    Ok(input)
}

fn create_private(destination: &Path) -> io::Result<File> {
    let mut write = OpenOptions::new();
    write.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        write.mode(0o600);
    }
    let output = write.open(destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(output)
}

pub(super) fn backup(
    source: &Path,
    destination: &Path,
    name: &str,
    check: &dyn Fn() -> anyhow::Result<()>,
) -> anyhow::Result<BackupFile> {
    let input = open_source(source)?;
    let before = input.metadata()?;
    let size = before.len();
    let mut entry = BackupFile::plain(name, size);
    #[cfg(target_os = "linux")]
    let chunk = crate::infra::resources::backup_copy_chunk(size);
    #[cfg(not(target_os = "linux"))]
    let chunk = None;
    if name == DATABASE_FILE_NAME {
        let output = create_private(&destination.with_file_name(COMPRESSED_DATABASE))?;
        // A single streaming frame, with no worker threads or intermediate copy.
        let mut encoder = Encoder::new(output, 1)?;
        encoder.include_checksum(true)?;
        encoder.set_pledged_src_size(Some(size))?;
        encoder.include_contentsize(true)?;
        copy_exact(&input, &mut encoder, size, chunk, check)?;
        check()?;
        let output = encoder.finish()?;
        entry.compression = Some("zstd".into());
        entry.compressed_size_bytes = Some(output.metadata()?.len());
        flush(&output)?;
    } else {
        let mut output = create_private(destination)?;
        copy_exact(&input, &mut output, size, chunk, check)?;
        ensure!(
            output.metadata()?.len() == size,
            "unexpected staged file length"
        );
    }
    let after = source.symlink_metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            (before.dev(), before.ino()) == (after.dev(), after.ino()),
            "backup source replaced during staging"
        );
    }
    ensure!(
        after.is_file() && after.len() == size && before.modified()? == after.modified()?,
        "backup file changed during staging"
    );
    Ok(entry)
}

fn copy_exact(
    input: &File,
    output: &mut impl Write,
    size: u64,
    chunk: Option<u64>,
    check: &dyn Fn() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut offset = 0;
    loop {
        check()?;
        // Probe one byte beyond the declared end, including when the
        // file ends on a chunk boundary. Never follow a growing input.
        let remaining = size - offset;
        // Poll shutdown even if the kernel page-cache hints are disabled.
        let limit = remaining.saturating_add(1).min(chunk.unwrap_or(8 << 20));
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

impl BackupFile {
    /// This is the only translation from a manifest entry to its stored bytes.
    pub(super) fn open(&self, dir: &Path) -> anyhow::Result<Box<dyn Read + Send>> {
        match (self.compression.as_deref(), self.compressed_size_bytes) {
            (None, None) => Ok(Box::new(Reader::open(
                &dir.join(&self.file_name),
                self.size_bytes,
            )?)),
            (Some("zstd"), Some(size)) if self.file_name == DATABASE_FILE_NAME => {
                let input = Reader::open(&dir.join(COMPRESSED_DATABASE), size)?;
                let mut decoder = Decoder::new(input)?.single_frame();
                decoder.window_log_max(22)?; // Limit even a corrupt frame to a 4 MiB window.
                let header = decoder.get_mut().fill_buf()?;
                // The frame descriptor after the magic must require a checksum.
                ensure!(
                    header.starts_with(&zstd::zstd_safe::MAGICNUMBER.to_le_bytes())
                        && header.get(4).is_some_and(|flags| flags & 4 != 0)
                        && zstd::zstd_safe::get_frame_content_size(header).ok()
                            == Some(Some(self.size_bytes)),
                    "invalid database backup frame or size"
                );
                Ok(Box::new(DatabaseReader(decoder)))
            }
            _ => anyhow::bail!("invalid backup compression metadata"),
        }
    }

    pub(crate) fn copy_to(&self, dir: &Path, output: &mut impl Write) -> anyhow::Result<()> {
        let mut input = self.open(dir)?.take(self.size_bytes.saturating_add(1));
        ensure!(
            io::copy(&mut input, output)? == self.size_bytes,
            "backup file size mismatch"
        );
        Ok(())
    }

    pub(super) fn stage(&self, source: &Path, destination: &Path) -> anyhow::Result<()> {
        let mut output = create_private(destination)?;
        self.copy_to(source, &mut output)?;
        ensure!(
            output.metadata()?.len() == self.size_bytes,
            "unexpected staged file length"
        );
        flush(&output)?;
        Ok(())
    }
}

struct DatabaseReader(Decoder<'static, BufReader<Reader>>);

impl Read for DatabaseReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(out)?;
        // single_frame stops before a second frame, even an empty one. Check
        // the decoder's buffered input as well as the underlying file.
        if n == 0 && !out.is_empty() && !self.0.get_mut().fill_buf()?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing database backup data",
            ));
        }
        Ok(n)
    }
}

/// Reads a file of a known size without keeping large ones in the page cache.
struct Reader {
    file: File,
    offset: u64,
    #[cfg(target_os = "linux")]
    chunk: Option<u64>,
    #[cfg(target_os = "linux")]
    released: u64,
}

impl Reader {
    fn open(path: &Path, size: u64) -> anyhow::Result<Self> {
        let file = open_source(path)?;
        let actual = file.metadata()?.len();
        ensure!(
            actual == size,
            "backup file size mismatch: manifest={size}, actual={actual}"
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
                    let copied =
                        copy_exact(&File::open(&source)?, &mut output, expected, chunk, &|| {
                            Ok(())
                        });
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
        assert!(BackupFile::plain("source", 7).open(&dir).is_err());
        assert!(!target.exists());
        BackupFile::plain("source", 8).stage(&dir, &target)?;
        std::fs::write(&source, b"modified")?;
        assert!(backup(&source, &target, "target", &|| Ok(())).is_err());
        assert_eq!(std::fs::read(&target)?, b"original");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
