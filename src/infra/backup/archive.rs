//! One password-protected file that carries a whole backup to another disk or
//! machine. The byte layout is documented in docs/architecture/storage.md.
//!
//! Header (57 bytes, authenticated with every chunk) | chunks
//! Chunk n: XChaCha20-Poly1305 over 64 KiB of plaintext, with the nonce
//! prefix | n | last-chunk flag. Cut, reordered or extended files never open.
//! Plaintext: index length | JSON index | the files, in index order.
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use base64::Engine;
use bytes::Bytes;
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::{Zeroize, Zeroizing};

use super::*;
use crate::infra::credentials::{decode_root_key, ROOT_KEY_FILE_NAME};
use crate::infra::storage::sync_directory;

const MAGIC: &[u8; 8] = b"TSBACKUP";
const VERSION: u16 = 1;
pub(crate) const HEADER_BYTES: usize = 57;
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const SEALED: usize = CHUNK + TAG;
const MAX_INDEX: usize = 4 * 1024 * 1024;
/// Copying a large database must not fill a small host with dirty pages.
const SYNC_EVERY: u64 = 8 * 1024 * 1024;
const IMPORTING: &str = ".importing";

pub(crate) type Key = Zeroizing<[u8; 32]>;

/// Safe to show: none of these carries a password, a key or file contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ArchiveError {
    #[error("This is not a TokenSwitch backup file.")]
    NotABackup,
    #[error("The password is wrong or the file is damaged.")]
    PasswordOrDamaged,
    #[error("The backup file is incomplete. Copy or download it again.")]
    Incomplete,
    #[error(
        "The backup was made by a newer Client. Upgrade this Client first, then import it again."
    )]
    Newer,
    #[error("Not enough disk space to import the backup.")]
    NoSpace,
    #[error("The backup file contains entries that this Client does not accept.")]
    Rejected,
    #[error("The backup has too many files for one download.")]
    TooManyFiles,
    #[error("This Client uses another TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY than the backup. Set the original key or remove the variable, then import it again.")]
    OtherEnvironmentKey,
    #[error("Another backup is being downloaded. Try again when it is done.")]
    DownloadBusy,
    #[error("Another backup is being imported. Try again when it is done.")]
    ImportBusy,
    #[error("This import has ended. Choose the file again.")]
    ImportGone,
    #[error("This file is too large for the web page. Stop the Client and run `tokenswitch-client backup import <file>` on the machine.")]
    TooLargeForWeb,
    #[error("This backup belongs to another installation. Stop that one first and confirm it.")]
    OriginalNotStopped,
    #[error("The Client is busy. Try again in a moment.")]
    Busy,
    #[error("The key for this backup is missing. Set the TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY that was in use when it was made.")]
    KeyMissing,
    #[error("This Client is rented out or its settlement is not finished. Try again after the rental has ended and settled.")]
    ClientRented,
    #[error(
        "This Client is listed on the Client Market. Take it off the market first, then restore."
    )]
    ClientListed,
    #[error("A Share of this Client is rented out or its settlement is not finished. Try again after the rental has ended and settled.")]
    SharesRented,
}

impl ArchiveError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::NotABackup => "BACKUP_NOT_A_BACKUP",
            Self::PasswordOrDamaged => "BACKUP_PASSWORD_OR_DAMAGED",
            Self::Incomplete => "BACKUP_INCOMPLETE",
            Self::Newer => "BACKUP_VERSION_NEWER",
            Self::NoSpace => "BACKUP_NO_SPACE",
            Self::Rejected => "BACKUP_REJECTED",
            Self::TooManyFiles => "BACKUP_TOO_MANY_FILES",
            Self::OtherEnvironmentKey => "BACKUP_OTHER_KEY",
            Self::KeyMissing => "BACKUP_KEY_MISSING",
            Self::DownloadBusy => "BACKUP_DOWNLOAD_BUSY",
            Self::ImportBusy => "BACKUP_IMPORT_BUSY",
            Self::ImportGone => "BACKUP_IMPORT_GONE",
            Self::TooLargeForWeb => "BACKUP_TOO_LARGE_FOR_WEB",
            Self::OriginalNotStopped => "BACKUP_ORIGINAL_NOT_STOPPED",
            Self::Busy => "BACKUP_BUSY",
            Self::ClientRented => "BACKUP_CLIENT_RENTED",
            Self::ClientListed => "BACKUP_CLIENT_LISTED",
            Self::SharesRented => "BACKUP_SHARES_RENTED",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Header([u8; HEADER_BYTES]);

impl Header {
    fn new() -> Self {
        let params = argon2::Params::default();
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&VERSION.to_be_bytes());
        bytes[10..14].copy_from_slice(&params.m_cost().to_be_bytes());
        bytes[14..18].copy_from_slice(&params.t_cost().to_be_bytes());
        bytes[18..22].copy_from_slice(&params.p_cost().to_be_bytes());
        rand::thread_rng().fill_bytes(&mut bytes[22..]);
        Self(bytes)
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, ArchiveError> {
        if !bytes.starts_with(MAGIC) {
            return Err(ArchiveError::NotABackup);
        }
        let header = Self(bytes.try_into().map_err(|_| ArchiveError::Incomplete)?);
        // The file chooses the cost. Never spend more than our own archives.
        let default = argon2::Params::default();
        if u16::from_be_bytes([bytes[8], bytes[9]]) != VERSION
            || header.cost(10) > default.m_cost()
            || header.cost(14) > 10
            || header.cost(18) > 4
        {
            return Err(ArchiveError::Newer);
        }
        Ok(header)
    }

    fn cost(&self, at: usize) -> u32 {
        u32::from_be_bytes(self.0[at..at + 4].try_into().expect("four bytes"))
    }

    /// Needs the default password-hash memory. The caller holds its permit.
    pub(crate) fn derive_key(&self, password: &str) -> Result<Key, ArchiveError> {
        let params = argon2::Params::new(self.cost(10), self.cost(14), self.cost(18), Some(32))
            .map_err(|_| ArchiveError::PasswordOrDamaged)?;
        let mut key = Key::default();
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &self.0[22..38], key.as_mut())
            .map_err(|_| ArchiveError::PasswordOrDamaged)?;
        Ok(key)
    }

    fn nonce(&self, chunk: u32, last: bool) -> XNonce {
        let mut nonce = XNonce::default();
        nonce[..19].copy_from_slice(&self.0[38..]);
        nonce[19..23].copy_from_slice(&chunk.to_be_bytes());
        nonce[23] = u8::from(last);
        nonce
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    /// Commit time of the Client that wrote the file. The package version is
    /// the same in every release, so only this tells a newer one apart.
    client_built_at: String,
    store_schema: Option<u32>,
    manifest: BackupManifest,
}

impl Index {
    fn made_by_newer_client(&self) -> bool {
        let parse = |at: &str| chrono::DateTime::parse_from_rfc3339(at).ok();
        parse(&self.client_built_at)
            .zip(parse(crate::build_info::build_info().commit_time))
            .is_some_and(|(theirs, ours)| theirs > ours)
    }

    fn rejected(&self) -> ArchiveError {
        if self.made_by_newer_client() {
            ArchiveError::Newer
        } else {
            ArchiveError::Rejected
        }
    }
}

/// Only names that this Client writes into its own backups may travel.
fn portable(name: &str, allowed: &[String]) -> bool {
    validate_backup_file_name(name).is_ok()
        && name != BACKUP_MANIFEST_FILE_NAME
        && name
            .split('/')
            .next()
            .is_some_and(|top| allowed.iter().any(|name| name == top))
}

enum Source {
    Memory(Zeroizing<Vec<u8>>),
    File(PathBuf, BackupFile),
}

/// Produces the archive one chunk at a time, holding a single chunk in memory.
pub(crate) struct Export {
    header: Header,
    cipher: XChaCha20Poly1305,
    chunk: u32,
    sources: VecDeque<Source>,
    current: Option<(Box<dyn Read + Send>, u64)>,
    left: u64,
    sent_header: bool,
    pub(crate) created_at_ms: u128,
    pub(crate) total: u64,
    _pin: Pin,
}

impl Export {
    /// `environment` is the root key from the environment, which no backup on
    /// disk contains. It travels inside the encrypted file instead.
    pub(crate) fn open(
        config_dir: &Path,
        backup_id: &str,
        allowed: &[String],
        store_schema: Option<u32>,
        environment: Option<&Key>,
    ) -> anyhow::Result<PreparedExport> {
        validate_backup_id(backup_id)?;
        let pin = Pin::new(config_dir, backup_id);
        let dir = backup_dir(config_dir, backup_id)?;
        let mut manifest = read_manifest(config_dir, backup_id)?;
        manifest.files.retain(|file| {
            file.file_name != ROOT_KEY_FILE_NAME && portable(&file.file_name, allowed)
        });
        let key = match environment {
            Some(key) => {
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.as_slice()) + "\n"
            }
            None => match fs::read_to_string(dir.join(ROOT_KEY_FILE_NAME)) {
                Ok(key) => key,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(ArchiveError::KeyMissing.into())
                }
                Err(error) => return Err(error.into()),
            },
        };
        let key = Zeroizing::new(key.into_bytes());
        let mut sources = VecDeque::with_capacity(manifest.files.len() + 2);
        for file in manifest.take_sources() {
            if file.size_bytes == 0 {
                // A final empty file would never be visited by seal().
                file.copy_to(&dir, &mut std::io::sink())?;
            } else {
                sources.push_back(Source::File(dir.clone(), file));
            }
        }
        manifest
            .files
            .insert(0, BackupFile::plain(ROOT_KEY_FILE_NAME, key.len() as u64));
        sources.push_front(Source::Memory(key));
        let created_at_ms = manifest.created_at_ms;
        let files = manifest.size_bytes();
        let json = serde_json::to_vec(&Index {
            client_built_at: crate::build_info::build_info().commit_time.into(),
            store_schema,
            manifest,
        })?;
        if json.len() > MAX_INDEX {
            return Err(ArchiveError::TooManyFiles.into());
        }
        let mut index = (json.len() as u32).to_be_bytes().to_vec();
        index.extend(json);
        let plaintext = files
            .checked_add(index.len() as u64)
            .filter(|size| size.div_ceil(CHUNK as u64) <= u32::MAX as u64)
            .context("backup is too large")?;
        sources.push_front(Source::Memory(Zeroizing::new(index)));
        Ok(PreparedExport {
            header: Header::new(),
            sources,
            plaintext,
            created_at_ms,
            pin,
        })
    }

    /// `None` after the last chunk. Any error ends the archive early, which
    /// the reader reports as an incomplete file.
    pub(crate) fn next_chunk(&mut self) -> Option<anyhow::Result<Bytes>> {
        if !self.sent_header {
            self.sent_header = true;
            return Some(Ok(Bytes::copy_from_slice(&self.header.0)));
        }
        (self.left > 0).then(|| self.seal())
    }

    fn seal(&mut self) -> anyhow::Result<Bytes> {
        let size = self.left.min(CHUNK as u64) as usize;
        let mut buffer = Vec::with_capacity(size + TAG);
        while buffer.len() < size {
            if self.current.is_none() {
                self.current = Some(match self.sources.pop_front().context("missing source")? {
                    Source::Memory(bytes) => {
                        let size = bytes.len() as u64;
                        (Box::new(MemoryReader(bytes, 0)), size)
                    }
                    Source::File(dir, file) => (file.open(&dir)?, file.size_bytes),
                });
            }
            let (reader, left) = self.current.as_mut().expect("source opened above");
            let take = (*left).min((size - buffer.len()) as u64);
            // Read through EOF before sealing the last bytes of each file.
            // This also verifies the zstd checksum and rejects trailing data.
            let read = reader
                .take(take + u64::from(take == *left))
                .read_to_end(&mut buffer)? as u64;
            anyhow::ensure!(read == take, "backup file changed during download");
            *left -= read;
            if *left == 0 {
                self.current = None;
            }
        }
        self.left -= size as u64;
        self.cipher
            .encrypt_in_place(
                &self.header.nonce(self.chunk, self.left == 0),
                &self.header.0,
                &mut buffer,
            )
            .map_err(|_| anyhow::anyhow!("encrypt backup"))?;
        self.chunk = self.chunk.checked_add(1).context("backup is too large")?;
        Ok(buffer.into())
    }
}

struct MemoryReader(Zeroizing<Vec<u8>>, usize);

impl Read for MemoryReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let read = (&self.0[self.1..]).read(out)?;
        self.1 += read;
        Ok(read)
    }
}

/// Everything about a download except the slow password hash.
pub(crate) struct PreparedExport {
    pub(crate) header: Header,
    sources: VecDeque<Source>,
    plaintext: u64,
    created_at_ms: u128,
    pin: Pin,
}

impl PreparedExport {
    pub(crate) fn start(self, key: &Key) -> Export {
        Export {
            header: self.header,
            cipher: XChaCha20Poly1305::new(key.as_slice().into()),
            chunk: 0,
            sources: self.sources,
            current: None,
            left: self.plaintext,
            sent_header: false,
            created_at_ms: self.created_at_ms,
            total: HEADER_BYTES as u64
                + self.plaintext
                + self.plaintext.div_ceil(CHUNK as u64) * TAG as u64,
            _pin: self.pin,
        }
    }
}

/// A private directory below `backups/` that removes itself unless committed.
struct Stage {
    config_dir: PathBuf,
    id: String,
    committed: bool,
}

impl Stage {
    fn new(config_dir: &Path) -> anyhow::Result<Self> {
        let root = backups_dir(config_dir);
        fs::create_dir_all(&root)?;
        set_private_directory_permissions(&root)?;
        let stage = Self {
            config_dir: config_dir.into(),
            id: generate_backup_id(),
            committed: false,
        };
        fs::create_dir(stage.path()).map_err(disk_error)?;
        set_private_directory_permissions(&stage.path())?;
        Ok(stage)
    }

    fn path(&self) -> PathBuf {
        backups_dir(&self.config_dir).join(format!(".{}{IMPORTING}", self.id))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.committed {
            cleanup_incomplete_backup_dir(&self.path());
        }
    }
}

/// Decrypted files that a killed process left behind. The caller holds the
/// data-directory lock and no import is running.
pub(crate) fn remove_abandoned_imports(config_dir: &Path) -> anyhow::Result<()> {
    let entries = match fs::read_dir(backups_dir(config_dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name().to_str().is_some_and(is_import_stage) {
            cleanup_incomplete_backup_dir(&entry.path());
        }
    }
    Ok(())
}

pub(crate) fn is_import_stage(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|name| name.strip_suffix(IMPORTING))
        .is_some_and(is_generated_backup_id)
}

/// `path` lies below a stage, which already exists.
fn create_private_parents(path: &Path) -> anyhow::Result<()> {
    let parent = path.parent().context("invalid backup path")?;
    if !parent.is_dir() {
        create_private_parents(parent)?;
        fs::create_dir(parent).map_err(disk_error)?;
        set_private_directory_permissions(parent)?;
    }
    Ok(())
}

fn sync_tree(dir: &Path) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    sync_directory(dir)
}

fn disk_error(error: std::io::Error) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::StorageFull
        || error.raw_os_error() == Some(libc::ENOSPC)
        || error.raw_os_error() == Some(libc::EDQUOT)
    {
        ArchiveError::NoSpace.into()
    } else {
        error.into()
    }
}

/// Decrypts an archive into a private stage while it arrives. After any error
/// the value must be dropped, which removes the stage.
pub(crate) struct Import {
    stage: Stage,
    allowed: Vec<String>,
    header: Header,
    cipher: XChaCha20Poly1305,
    chunk: u32,
    /// Encrypted bytes still to come, and the plaintext they must contain.
    left: u64,
    plaintext: u64,
    buffer: Vec<u8>,
    head: Vec<u8>,
    index: Option<Index>,
    file: usize,
    output: Option<(File, u64)>,
    unsynced: u64,
}

impl Import {
    /// `total` is the size of the whole file. It decides which chunk is last,
    /// so a file of another length fails to authenticate or to match its index.
    pub(crate) fn new(
        config_dir: &Path,
        header: Header,
        key: &Key,
        total: u64,
        allowed: Vec<String>,
    ) -> anyhow::Result<Self> {
        let body = total.saturating_sub(HEADER_BYTES as u64);
        let last = body % SEALED as u64;
        if body <= TAG as u64 || (last > 0 && last <= TAG as u64) {
            return Err(ArchiveError::Incomplete.into());
        }
        let stage = Stage::new(config_dir)?;
        if fs2::available_space(stage.path())? < total {
            return Err(ArchiveError::NoSpace.into());
        }
        Ok(Self {
            stage,
            allowed,
            header,
            cipher: XChaCha20Poly1305::new(key.as_slice().into()),
            chunk: 0,
            left: body,
            plaintext: body - body.div_ceil(SEALED as u64) * TAG as u64,
            buffer: Vec::with_capacity(SEALED),
            head: Vec::new(),
            index: None,
            file: 0,
            output: None,
            unsynced: 0,
        })
    }

    pub(crate) fn push(&mut self, mut bytes: &[u8]) -> anyhow::Result<()> {
        while !bytes.is_empty() {
            let size = self.left.min(SEALED as u64) as usize;
            if size == 0 {
                return Err(ArchiveError::PasswordOrDamaged.into());
            }
            let take = bytes.len().min(size - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.buffer.len() == size {
                self.left -= size as u64;
                self.open_chunk()?;
            }
        }
        Ok(())
    }

    fn open_chunk(&mut self) -> anyhow::Result<()> {
        let mut buffer = std::mem::take(&mut self.buffer);
        let nonce = self.header.nonce(self.chunk, self.left == 0);
        self.cipher
            .decrypt_in_place(&nonce, &self.header.0, &mut buffer)
            .map_err(|_| ArchiveError::PasswordOrDamaged)?;
        self.chunk = self
            .chunk
            .checked_add(1)
            .ok_or(ArchiveError::PasswordOrDamaged)?;
        let result = self.consume(&buffer);
        buffer.zeroize();
        self.buffer = buffer;
        result
    }

    fn consume(&mut self, mut plain: &[u8]) -> anyhow::Result<()> {
        if self.index.is_none() {
            plain = self.read_index(plain)?;
        }
        while !plain.is_empty() {
            let Some((output, left)) = self.output.as_mut() else {
                return Err(ArchiveError::PasswordOrDamaged.into());
            };
            let take = plain
                .len()
                .min((*left).try_into().unwrap_or(usize::MAX))
                .min(CHUNK);
            output.write_all(&plain[..take]).map_err(disk_error)?;
            *left -= take as u64;
            plain = &plain[take..];
            self.unsynced += take as u64;
            if self.unsynced >= SYNC_EVERY {
                self.unsynced = 0;
                file_copy::flush(output).map_err(disk_error)?;
            }
            if *left == 0 {
                self.next_file()?;
            }
        }
        Ok(())
    }

    fn read_index<'a>(&mut self, plain: &'a [u8]) -> anyhow::Result<&'a [u8]> {
        let mut used = plain.len().min(4_usize.saturating_sub(self.head.len()));
        self.head.extend_from_slice(&plain[..used]);
        if self.head.len() < 4 {
            return Ok(&[]);
        }
        let size = u32::from_be_bytes(self.head[..4].try_into().expect("four bytes")) as usize;
        if size > MAX_INDEX {
            return Err(ArchiveError::Rejected.into());
        }
        let take = (plain.len() - used).min(4 + size - self.head.len());
        self.head.extend_from_slice(&plain[used..used + take]);
        used += take;
        if self.head.len() < 4 + size {
            return Ok(&[]);
        }
        let head = std::mem::take(&mut self.head);
        let index: Index =
            serde_json::from_slice(&head[4..]).map_err(|_| ArchiveError::Rejected)?;
        self.check_index(&index, head.len() as u64)?;
        self.index = Some(index);
        self.next_file()?;
        Ok(&plain[used..])
    }

    fn check_index(&self, index: &Index, head: u64) -> anyhow::Result<()> {
        let newest = crate::repository::server_sqlite::SCHEMA_VERSION as u32;
        if index.store_schema.is_some_and(|schema| schema > newest) {
            return Err(ArchiveError::Newer.into());
        }
        let mut names = BTreeSet::new();
        let mut expected = head;
        for file in &index.manifest.files {
            if file.compression.is_some()
                || file.compressed_size_bytes.is_some()
                || !portable(&file.file_name, &self.allowed)
                || !names.insert(&file.file_name)
            {
                return Err(index.rejected().into());
            }
            expected = expected
                .checked_add(file.size_bytes)
                .ok_or(ArchiveError::Rejected)?;
        }
        match expected.cmp(&self.plaintext) {
            std::cmp::Ordering::Greater => return Err(ArchiveError::Incomplete.into()),
            std::cmp::Ordering::Less => return Err(ArchiveError::PasswordOrDamaged.into()),
            std::cmp::Ordering::Equal => {}
        }
        check_space(&self.stage.path(), &[], &index.manifest.files).map_err(|error| {
            tracing::warn!(%error, "backup import refused");
            ArchiveError::NoSpace.into()
        })
    }

    /// Close the finished file, then create the next one and any empty ones.
    fn next_file(&mut self) -> anyhow::Result<()> {
        if let Some((output, _)) = self.output.take() {
            file_copy::flush(&output).map_err(disk_error)?;
        }
        let files = &self.index.as_ref().context("index read")?.manifest.files;
        while let Some(file) = files.get(self.file) {
            self.file += 1;
            let path = self.stage.path().join(&file.file_name);
            create_private_parents(&path)?;
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let output = options.open(&path).map_err(disk_error)?;
            if file.size_bytes > 0 {
                self.output = Some((output, file.size_bytes));
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> anyhow::Result<Staged> {
        let complete = self.left == 0 && self.buffer.is_empty();
        let index = self.index.filter(|_| complete && self.output.is_none());
        Ok(Staged {
            stage: self.stage,
            index: index.ok_or(ArchiveError::Incomplete)?,
        })
    }
}

/// A fully decrypted archive. Nothing outside its private stage has changed.
pub(crate) struct Staged {
    stage: Stage,
    index: Index,
}

impl Staged {
    pub(crate) fn dir(&self) -> PathBuf {
        self.stage.path()
    }

    /// An environment key always wins over `accounts.key`. A different one
    /// could never read the restored accounts, and the same one stays out of
    /// the data directory, as before.
    pub(crate) fn match_environment_key(
        &mut self,
        environment: Option<&Key>,
    ) -> anyhow::Result<()> {
        let path = self.dir().join(ROOT_KEY_FILE_NAME);
        let packaged = match fs::read_to_string(&path) {
            Ok(key) => Zeroizing::new(key),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ArchiveError::KeyMissing.into())
            }
            Err(error) => return Err(error.into()),
        };
        let packaged =
            Key::new(decode_root_key(packaged.trim()).map_err(|_| ArchiveError::Rejected)?);
        let Some(environment) = environment else {
            return Ok(());
        };
        if packaged != *environment {
            return Err(ArchiveError::OtherEnvironmentKey.into());
        }
        fs::remove_file(&path)?;
        self.index
            .manifest
            .files
            .retain(|file| file.file_name != ROOT_KEY_FILE_NAME);
        Ok(())
    }

    /// Store readers may rewrite or add files. Give them hard links in a second
    /// private directory, so what was checked is what gets stored.
    pub(crate) fn check(
        &self,
        validate: impl FnOnce(&Path, &BackupManifest) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let check = Stage::new(&self.stage.config_dir)?;
        for file in &self.index.manifest.files {
            let link = check.path().join(&file.file_name);
            create_private_parents(&link)?;
            fs::hard_link(self.dir().join(&file.file_name), &link).map_err(disk_error)?;
        }
        validate(&check.path(), &self.index.manifest).map_err(|error| {
            if self.index.made_by_newer_client() {
                tracing::warn!(%error, "a newer Client wrote this backup");
                ArchiveError::Newer.into()
            } else {
                error
            }
        })
    }

    /// Turn the stage into an ordinary backup that is never pruned.
    pub(crate) fn commit(mut self) -> anyhow::Result<BackupManifest> {
        let mut manifest = self.index.manifest.clone();
        manifest.display_name = manifest.name().map(str::to_owned);
        manifest.reason = Some(IMPORT_REASON.into());
        manifest.id.clone_from(&self.stage.id);
        let stage = self.dir();
        crate::infra::storage::write_json_pretty(&stage.join(BACKUP_MANIFEST_FILE_NAME), &manifest)
            .context("write imported backup manifest")?;
        sync_tree(&stage)?;
        fs::rename(&stage, backup_dir(&self.stage.config_dir, &manifest.id)?)?;
        self.stage.committed = true;
        sync_directory(&backups_dir(&self.stage.config_dir))?;
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests;
