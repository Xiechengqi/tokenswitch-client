use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::domain::settings::ui_settings::ParsedLogConfig;
use crate::logging::{
    merge_tail_lines, open_log_append, persistent_log_path, tail_file_lines, RING_BUFFER_CAPACITY,
};

const PERSISTENT_LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
const PERSISTENT_LOG_BACKUP_COUNT: usize = 2;
const PERSISTENT_LOG_WRITE_QUEUE_CAPACITY: usize = 8_192;
const EDGE_LINE_BYTES: usize = 4 * 1024;
const EDGE_RING_CAPACITY: usize = 1024;
const EDGE_QUEUE_CAPACITY: usize = 256;
// Budget 256 KiB per owner, reserving 32 KiB each for the ring's Arc<str>
// entries and the writer's queue slots. Charge shared payloads to both owners
// so a stalled disk cannot evict the live tail.
const EDGE_PAYLOAD_BYTES: usize = 224 * 1024;
const _: () = assert!(EDGE_LINE_BYTES <= EDGE_PAYLOAD_BYTES);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogTailAccessError {
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LogTailSource {
    Buffer,
    File,
    BufferAndFile,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogTailResponse {
    pub lines: usize,
    pub truncated: bool,
    pub source: LogTailSource,
    pub path: String,
    pub content: String,
}

#[derive(Debug)]
struct LogBuffer {
    lines: VecDeque<Arc<str>>,
    bytes: usize,
}

#[derive(Debug)]
struct QueuedLine {
    path: Arc<PathBuf>,
    line: Arc<str>,
    _bytes: Option<OwnedSemaphorePermit>,
}

#[derive(Debug)]
pub struct LogCapture {
    enabled: AtomicBool,
    file_error_reported: Arc<AtomicBool>,
    buffer: Mutex<LogBuffer>,
    file_path: Mutex<Arc<PathBuf>>,
    capacity: usize,
    queue_bytes: Option<Arc<Semaphore>>,
    file_sender: Option<SyncSender<QueuedLine>>,
    file_writer: Option<JoinHandle<()>>,
    dropped_file_lines: AtomicU64,
}

impl LogCapture {
    pub fn new(capacity: usize) -> Self {
        Self::with_profile(capacity, crate::infra::edge::enabled())
    }

    pub(super) fn with_profile(capacity: usize, limited: bool) -> Self {
        let (ring_size, queue_size) = if limited {
            (EDGE_RING_CAPACITY, EDGE_QUEUE_CAPACITY)
        } else {
            (RING_BUFFER_CAPACITY, PERSISTENT_LOG_WRITE_QUEUE_CAPACITY)
        };
        let capacity = capacity.clamp(1, ring_size);
        let (file_sender, file_receiver) = mpsc::sync_channel::<QueuedLine>(queue_size);
        let file_error_reported = Arc::new(AtomicBool::new(false));
        let writer_error = file_error_reported.clone();
        let file_writer = std::thread::Builder::new()
            .name("tokenswitch-log-writer".to_string())
            .spawn(move || {
                while let Ok(entry) = file_receiver.recv() {
                    match append_rotating_line(
                        &entry.path,
                        &entry.line,
                        PERSISTENT_LOG_MAX_BYTES,
                        PERSISTENT_LOG_BACKUP_COUNT,
                    ) {
                        Ok(()) => writer_error.store(false, Ordering::Relaxed),
                        Err(error) => {
                            if !writer_error.swap(true, Ordering::Relaxed) {
                                eprintln!(
                                    "tokenswitch-client persistent log write failed for {}: {error}",
                                    entry.path.display()
                                );
                            }
                        }
                    }
                }
            })
            .expect("spawn persistent log writer");
        Self {
            enabled: AtomicBool::new(true),
            file_error_reported,
            buffer: Mutex::new(LogBuffer {
                lines: VecDeque::with_capacity(capacity),
                bytes: 0,
            }),
            file_path: Mutex::new(Arc::new(PathBuf::new())),
            capacity,
            queue_bytes: limited.then(|| Arc::new(Semaphore::new(EDGE_PAYLOAD_BYTES))),
            file_sender: Some(file_sender),
            file_writer: Some(file_writer),
            dropped_file_lines: AtomicU64::new(0),
        }
    }

    pub fn apply_config(&self, config: &ParsedLogConfig, config_dir: &Path) {
        self.enabled.store(config.enabled, Ordering::Relaxed);
        if config.enabled {
            *self.file_path.lock().expect("log file path lock") =
                Arc::new(persistent_log_path(config_dir));
        }
    }

    pub fn push_line(&self, line: String) {
        self.push_str(&line);
    }

    pub(super) fn line_limit(&self) -> usize {
        if self.queue_bytes.is_some() {
            EDGE_LINE_BYTES
        } else {
            usize::MAX
        }
    }

    pub(super) fn push_str(&self, line: &str) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let line = bounded_persistent_line(line, self.line_limit() as u64);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let stored = Arc::<str>::from(trimmed);
        let mut buffer = self.buffer.lock().expect("log buffer lock");
        while buffer.lines.len() >= self.capacity
            || (self.queue_bytes.is_some() && buffer.bytes + stored.len() > EDGE_PAYLOAD_BYTES)
        {
            let evicted = buffer
                .lines
                .pop_front()
                .expect("line fits an empty log ring");
            buffer.bytes -= evicted.len();
        }
        buffer.bytes += stored.len();
        buffer.lines.push_back(stored.clone());
        drop(buffer);

        let file_path = self.file_path.lock().expect("log file path lock").clone();
        if file_path.as_os_str().is_empty() {
            return;
        }
        let Some(file_sender) = self.file_sender.as_ref() else {
            return;
        };
        let bytes = if let Some(budget) = &self.queue_bytes {
            let cost = stored.len() + file_path.as_os_str().len();
            let Ok(permit) = budget
                .clone()
                .try_acquire_many_owned(u32::try_from(cost).unwrap_or(u32::MAX))
            else {
                return self.record_file_drop();
            };
            Some(permit)
        } else {
            None
        };
        match file_sender.try_send(QueuedLine {
            path: file_path,
            line: stored,
            _bytes: bytes,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.record_file_drop(),
            Err(TrySendError::Disconnected(_)) => {
                if !self.file_error_reported.swap(true, Ordering::Relaxed) {
                    eprintln!("tokenswitch-client persistent log writer is unavailable");
                }
            }
        }
    }

    fn record_file_drop(&self) {
        if self.queue_bytes.is_some() {
            metrics::counter!("tokenswitch_edge_log_dropped_lines_total").increment(1);
        }
        let dropped = self.dropped_file_lines.fetch_add(1, Ordering::Relaxed) + 1;
        if dropped.is_power_of_two() {
            eprintln!(
                "tokenswitch-client persistent log queue is full; dropped {dropped} file lines"
            );
        }
    }

    pub fn tail_lines(&self, lines: usize) -> Vec<String> {
        let buffer = self.buffer.lock().expect("log buffer lock");
        let start = buffer.lines.len().saturating_sub(lines);
        buffer
            .lines
            .iter()
            .skip(start)
            .map(ToString::to_string)
            .collect()
    }

    pub fn read_current_process_tail(&self, requested_lines: usize) -> LogTailResponse {
        let buffer = self.buffer.lock().expect("log buffer lock");
        let total_available = buffer.lines.len();
        let start = total_available.saturating_sub(requested_lines);
        let lines = buffer
            .lines
            .iter()
            .skip(start)
            .map(AsRef::as_ref)
            .collect::<Vec<&str>>();
        LogTailResponse {
            lines: lines.len(),
            truncated: total_available > requested_lines,
            source: LogTailSource::Buffer,
            path: String::new(),
            content: lines.join("\n"),
        }
    }

    pub fn read_tail(
        &self,
        _config: &ParsedLogConfig,
        config_dir: &Path,
        requested_lines: usize,
    ) -> LogTailResponse {
        let configured_path = self.file_path.lock().expect("log file path lock");
        let path = if configured_path.as_os_str().is_empty() {
            Arc::new(persistent_log_path(config_dir))
        } else {
            configured_path.clone()
        };
        drop(configured_path);
        let buffer = self.tail_lines(requested_lines);
        let file = tail_rotating_files(&path, requested_lines, PERSISTENT_LOG_BACKUP_COUNT)
            .unwrap_or_default();
        let total_available = buffer.len() + file.len();
        let (merged, source) = merge_tail_lines(buffer, file, requested_lines);
        LogTailResponse {
            lines: merged.len(),
            truncated: total_available > requested_lines,
            source,
            path: path.display().to_string(),
            content: merged.join("\n"),
        }
    }

    #[cfg(test)]
    fn set_file_path_for_test(&self, path: PathBuf) {
        *self.file_path.lock().expect("log file path lock") = Arc::new(path);
    }
}

impl Drop for LogCapture {
    fn drop(&mut self) {
        drop(self.file_sender.take());
        if self
            .file_writer
            .take()
            .is_some_and(|writer| writer.join().is_err())
        {
            eprintln!("tokenswitch-client persistent log writer panicked during shutdown");
        }
    }
}

pub(super) fn append_rotating_line(
    path: &Path,
    line: &str,
    max_bytes: u64,
    backup_count: usize,
) -> io::Result<()> {
    let line = bounded_persistent_line(line, max_bytes);
    let additional_bytes = u64::try_from(line.len())
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let current_bytes = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    if current_bytes > 0 && current_bytes.saturating_add(additional_bytes) > max_bytes {
        rotate_files(path, backup_count, max_bytes)?;
    }
    let mut file = open_log_append(path)?;
    writeln!(file, "{line}")
}

fn bounded_persistent_line(line: &str, max_bytes: u64) -> Cow<'_, str> {
    const TRUNCATED_SUFFIX: &str = " ... [persistent log line truncated]";

    let max_line_bytes = usize::try_from(max_bytes.saturating_sub(1)).unwrap_or(usize::MAX);
    if line.len() <= max_line_bytes {
        return Cow::Borrowed(line);
    }
    let suffix = if TRUNCATED_SUFFIX.len() <= max_line_bytes {
        TRUNCATED_SUFFIX
    } else {
        ""
    };
    let mut end = max_line_bytes.saturating_sub(suffix.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(format!("{}{suffix}", &line[..end]))
}

fn rotate_files(path: &Path, backup_count: usize, max_bytes: u64) -> io::Result<()> {
    if backup_count == 0 {
        return open_private_truncate(path).map(|_| ());
    }
    for index in (1..=backup_count).rev() {
        let source = if index == 1 {
            path.to_path_buf()
        } else {
            rotated_path(path, index - 1)
        };
        let target = rotated_path(path, index);
        match std::fs::metadata(&source) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match std::fs::rename(&source, &target) {
            Ok(()) => trim_file_to_tail(&target, max_bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn trim_file_to_tail(path: &Path, max_bytes: u64) -> io::Result<()> {
    let mut source = File::open(path)?;
    let file_bytes = source.metadata()?.len();
    if file_bytes <= max_bytes {
        return Ok(());
    }
    let start = file_bytes - max_bytes;
    source.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::with_capacity(usize::try_from(max_bytes).unwrap_or(usize::MAX));
    source.read_to_end(&mut tail)?;
    if start > 0 {
        if let Some(first_newline) = tail.iter().position(|byte| *byte == b'\n') {
            tail.drain(..=first_newline);
        }
    }
    let temporary = rotated_temporary_path(path);
    let mut output = open_private_truncate(&temporary)?;
    output.write_all(&tail)?;
    output.sync_all()?;
    std::fs::rename(temporary, path)
}

fn tail_rotating_files(path: &Path, lines: usize, backup_count: usize) -> io::Result<Vec<String>> {
    let mut collected = Vec::new();
    for candidate in (1..=backup_count)
        .rev()
        .map(|index| rotated_path(path, index))
        .chain(std::iter::once(path.to_path_buf()))
    {
        match tail_file_lines(&candidate, lines) {
            Ok(mut candidate_lines) => collected.append(&mut candidate_lines),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        if collected.len() > lines {
            collected.drain(..collected.len() - lines);
        }
    }
    Ok(collected)
}

pub(super) fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let mut rotated = path.as_os_str().to_os_string();
    rotated.push(format!(".{index}"));
    PathBuf::from(rotated)
}

fn rotated_temporary_path(path: &Path) -> PathBuf {
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".rotate-tmp");
    PathBuf::from(temporary)
}

fn open_private_truncate(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub type SharedLogCapture = Arc<LogCapture>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_log_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-log-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create log test directory");
        dir.join("server.log")
    }

    #[test]
    fn push_line_respects_capacity() {
        let path = test_log_path("capacity");
        let capture = LogCapture::new(2);
        capture.set_file_path_for_test(path.clone());
        capture.push_line("one".into());
        capture.push_line("two".into());
        capture.push_line("three".into());
        let lines = capture.tail_lines(10);
        assert_eq!(lines, vec!["two", "three"]);
        drop(capture);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn edge_truncates_utf8_once_for_both_log_destinations() {
        let path = test_log_path("edge-lines");
        let capture = LogCapture::with_profile(2, true);
        capture.set_file_path_for_test(path.clone());
        let input = "中文".repeat(EDGE_LINE_BYTES);
        capture.push_line(input.clone());
        let line = capture.tail_lines(1).pop().unwrap();
        assert!(line.len() < EDGE_LINE_BYTES);
        assert!(line.starts_with("中文"));
        assert!(line.ends_with("[persistent log line truncated]"));
        assert!(!line.contains('\u{fffd}'));
        drop(capture);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{line}\n"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();

        let standard = LogCapture::with_profile(2, false);
        standard.push_line(input.clone());
        assert_eq!(standard.tail_lines(1), vec![input]);
    }

    #[test]
    fn edge_ring_keeps_the_newest_lines_under_both_limits() {
        let capture = LogCapture::with_profile(RING_BUFFER_CAPACITY, true);
        for index in 0..=EDGE_RING_CAPACITY {
            capture.push_line(index.to_string());
        }
        let short = capture.tail_lines(RING_BUFFER_CAPACITY);
        assert_eq!(short.len(), EDGE_RING_CAPACITY);
        assert_eq!(short[0], "1");
        for index in 0..100 {
            capture.push_line(format!("{index:04}{}", "x".repeat(EDGE_LINE_BYTES - 5)));
        }
        let lines = capture.tail_lines(RING_BUFFER_CAPACITY);
        assert!(lines.iter().map(String::len).sum::<usize>() <= EDGE_PAYLOAD_BYTES);
        assert_eq!(lines.len(), EDGE_PAYLOAD_BYTES / (EDGE_LINE_BYTES - 1));
        assert!(lines.last().unwrap().starts_with("0099"));
    }

    #[test]
    fn stalled_disk_sheds_file_lines_and_resumes_without_losing_the_live_tail() {
        let mut capture = LogCapture::with_profile(2, true);
        capture.set_file_path_for_test("log".into());
        // Stop consuming until the byte limit fills before the slot limit.
        let (sender, stalled) = mpsc::sync_channel(EDGE_QUEUE_CAPACITY);
        capture.file_sender = Some(sender);
        let line = "x".repeat(EDGE_LINE_BYTES - 1);
        let fit = EDGE_PAYLOAD_BYTES / (line.len() + "log".len());
        for _ in 0..fit {
            capture.push_str(&line);
        }
        assert_eq!(capture.dropped_file_lines.load(Ordering::Relaxed), 0);
        let overflow = format!("overflow{line}");
        capture.push_str(&overflow);
        assert_eq!(capture.dropped_file_lines.load(Ordering::Relaxed), 1);
        assert!(capture.tail_lines(1)[0].starts_with("overflow"));
        drop(stalled.try_recv().unwrap());
        capture.push_str("resumed");
        assert_eq!(capture.dropped_file_lines.load(Ordering::Relaxed), 1);
        assert_eq!(&*stalled.try_iter().last().unwrap().line, "resumed");
    }

    #[test]
    fn current_process_tail_does_not_include_persisted_history() {
        let path = test_log_path("current-process");
        std::fs::write(&path, "previous process\n").unwrap();
        let capture = LogCapture::new(10);
        capture.set_file_path_for_test(path.clone());
        capture.push_line("current process".into());

        let tail = capture.read_current_process_tail(10);
        assert_eq!(tail.source, LogTailSource::Buffer);
        assert_eq!(tail.content, "current process");
        assert_eq!(tail.lines, 1);
        assert!(!tail.truncated);
        drop(capture);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn dropping_capture_drains_persistent_log_queue() {
        let path = test_log_path("drain-on-drop");
        let capture = LogCapture::new(10);
        capture.set_file_path_for_test(path.clone());
        capture.push_line("one".into());
        capture.push_line("two".into());

        drop(capture);

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn persistent_log_rotation_is_size_bounded_and_keeps_recent_backups() {
        let path = test_log_path("rotation");
        append_rotating_line(&path, "12345678", 10, 2).unwrap();
        append_rotating_line(&path, "two", 10, 2).unwrap();
        append_rotating_line(&path, "abcdef", 10, 2).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abcdef\n");
        assert_eq!(
            std::fs::read_to_string(rotated_path(&path, 1)).unwrap(),
            "two\n"
        );
        assert_eq!(
            std::fs::read_to_string(rotated_path(&path, 2)).unwrap(),
            "12345678\n"
        );
        assert_eq!(
            tail_rotating_files(&path, 10, 2).unwrap(),
            vec!["12345678", "two", "abcdef"]
        );

        append_rotating_line(&path, "last", 10, 2).unwrap();
        assert_eq!(
            tail_rotating_files(&path, 10, 2).unwrap(),
            vec!["two", "abcdef", "last"]
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn persistent_log_rotation_bounds_legacy_files_and_oversized_lines() {
        let path = test_log_path("hard-limit");
        std::fs::write(&path, "old\nold\nold\nold\n").unwrap();

        append_rotating_line(&path, "0123456789abcdef", 10, 2).unwrap();

        assert!(std::fs::metadata(&path).unwrap().len() <= 10);
        assert!(std::fs::metadata(rotated_path(&path, 1)).unwrap().len() <= 10);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
