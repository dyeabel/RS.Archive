use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::ArchiveError;

/// Cooperative cancellation and pause token shared across worker threads and Tauri commands.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn wait_if_paused(&self) -> Result<(), ArchiveError> {
        while self.is_paused() {
            if self.is_cancelled() {
                return Err(ArchiveError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(35));
        }
        if self.is_cancelled() {
            Err(ArchiveError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub fn check(&self) -> Result<(), ArchiveError> {
        if self.is_cancelled() {
            Err(ArchiveError::Cancelled)
        } else {
            self.wait_if_paused()
        }
    }
}

/// Live progress snapshot emitted to CLI or Desktop UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    pub operation: String,
    pub current_file: String,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
    pub speed_mb_s: f64,
    pub percent: f64,
    pub paused: bool,
}

/// How much of a compressed file has been read. It stands in for the unknown size of its content.
#[derive(Default)]
struct Input {
    read: AtomicU64,
    size: AtomicU64,
}

/// Counts what is read from a compressed file.
pub(crate) struct InputReader<R> {
    inner: R,
    input: Arc<Input>,
}

impl<R: Read> Read for InputReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.input.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Thread-safe progress tracker with throttled callback emission.
pub struct ProgressTracker {
    operation: String,
    started: Instant,
    files_done: AtomicU64,
    files_total: AtomicU64,
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    input: Arc<Input>,
    last_emit_ms: AtomicU64,
    paused: AtomicBool,
    output_limit: AtomicU64,
    limit_hit: AtomicBool,
    current_file: std::sync::Mutex<String>,
    callback: Arc<dyn Fn(ProgressEvent) + Send + Sync>,
}

impl ProgressTracker {
    pub fn new(
        operation: impl Into<String>,
        files_total: u64,
        bytes_total: u64,
        callback: impl Fn(ProgressEvent) + Send + Sync + 'static,
    ) -> Self {
        Self {
            operation: operation.into(),
            started: Instant::now(),
            files_done: AtomicU64::new(0),
            files_total: AtomicU64::new(files_total),
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(bytes_total),
            input: Arc::default(),
            last_emit_ms: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            output_limit: AtomicU64::new(u64::MAX),
            limit_hit: AtomicBool::new(false),
            current_file: std::sync::Mutex::new(String::new()),
            callback: Arc::new(callback),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
        self.maybe_emit(true);
    }

    pub fn noop(operation: impl Into<String>) -> Self {
        Self::new(operation, 0, 0, |_| {})
    }

    pub fn set_totals(&self, files_total: u64, bytes_total: u64) {
        self.files_total.store(files_total, Ordering::Relaxed);
        self.bytes_total.store(bytes_total, Ordering::Relaxed);
    }

    /// Count from zero again, for the next stage of the same job.
    pub fn restart(&self, files_total: u64, bytes_total: u64) {
        self.files_done.store(0, Ordering::Relaxed);
        self.bytes_done.store(0, Ordering::Relaxed);
        self.input.size.store(0, Ordering::Relaxed);
        self.set_totals(files_total, bytes_total);
        self.maybe_emit(true);
    }

    /// Without a total, progress follows how much of this compressed file has been read.
    pub(crate) fn input<R: Read>(&self, inner: R, size: u64) -> InputReader<R> {
        self.input.read.store(0, Ordering::Relaxed);
        self.input.size.store(size, Ordering::Relaxed);
        InputReader { inner, input: Arc::clone(&self.input) }
    }

    pub fn set_output_limit(&self, bytes: u64) {
        self.output_limit.store(bytes, Ordering::Relaxed);
    }

    /// The configured limit, if an operation ran into it.
    pub fn limit_hit(&self) -> Option<u64> {
        self.limit_hit
            .load(Ordering::Relaxed)
            .then(|| self.output_limit.load(Ordering::Relaxed))
    }

    /// Fail when writing `next` more bytes would exceed the output limit.
    pub fn reserve_output(&self, next: u64) -> io::Result<()> {
        let done = self.bytes_done.load(Ordering::Relaxed);
        if done.saturating_add(next) > self.output_limit.load(Ordering::Relaxed) {
            self.limit_hit.store(true, Ordering::Relaxed);
            return Err(io::Error::other("output size limit reached"));
        }
        Ok(())
    }

    pub fn set_current_file(&self, name: impl Into<String>) {
        if let Ok(mut guard) = self.current_file.lock() {
            *guard = name.into();
        }
        self.maybe_emit(false);
    }

    pub fn inc_files(&self, delta: u64) {
        self.files_done.fetch_add(delta, Ordering::Relaxed);
        self.maybe_emit(false);
    }

    pub fn inc_bytes(&self, delta: u64) {
        self.bytes_done.fetch_add(delta, Ordering::Relaxed);
        self.maybe_emit(false);
    }

    pub fn finish(&self) {
        self.maybe_emit(true);
    }

    pub fn snapshot(&self) -> ProgressEvent {
        let elapsed = self.started.elapsed();
        let elapsed_ms = elapsed.as_millis() as u64;
        let bytes_done = self.bytes_done.load(Ordering::Relaxed);
        let bytes_total = self.bytes_total.load(Ordering::Relaxed);
        let files_done = self.files_done.load(Ordering::Relaxed);
        let files_total = self.files_total.load(Ordering::Relaxed);
        let secs = elapsed.as_secs_f64();
        let speed_mb_s = if secs > 0.001 {
            (bytes_done as f64 / (1024.0 * 1024.0)) / secs
        } else {
            0.0
        };
        let input_size = self.input.size.load(Ordering::Relaxed);
        let share = |done: u64, total: u64| (done as f64 / total as f64 * 100.0).min(100.0);
        let percent = if bytes_total > 0 {
            share(bytes_done, bytes_total)
        } else if input_size > 0 {
            share(self.input.read.load(Ordering::Relaxed), input_size)
        } else if files_total > 0 {
            share(files_done, files_total)
        } else {
            0.0
        };
        let paused = self.paused.load(Ordering::Relaxed);
        let eta_ms = if bytes_total > bytes_done && speed_mb_s > 0.01 {
            let remaining = (bytes_total - bytes_done) as f64;
            let bytes_per_sec = speed_mb_s * 1024.0 * 1024.0;
            Some(((remaining / bytes_per_sec) * 1000.0).round() as u64)
        } else if bytes_total == 0 && input_size > 0 && percent >= 1.0 {
            Some((elapsed_ms as f64 * (100.0 - percent) / percent) as u64)
        } else {
            None
        };
        let current_file = self
            .current_file
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        ProgressEvent {
            operation: self.operation.clone(),
            current_file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
            elapsed_ms,
            eta_ms,
            speed_mb_s,
            percent,
            paused,
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn maybe_emit(&self, force: bool) {
        let now_ms = self.started.elapsed().as_millis() as u64;
        if !force {
            let prev = self.last_emit_ms.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev) < 60 {
                return;
            }
            if self
                .last_emit_ms
                .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                return;
            }
        }
        (self.callback)(self.snapshot());
    }
}

/// Must not be `ErrorKind::Interrupted`: `io::copy` and `write_all` retry that kind forever.
fn cancelled_io() -> io::Error {
    io::Error::other("operation cancelled")
}

/// Reader wrapper that tracks processed bytes and aborts promptly on cancellation.
pub struct TrackedReader<'a, R> {
    inner: R,
    tracker: &'a ProgressTracker,
    cancel: &'a CancelToken,
}

impl<'a, R> TrackedReader<'a, R> {
    pub fn new(inner: R, tracker: &'a ProgressTracker, cancel: &'a CancelToken) -> Self {
        Self {
            inner,
            tracker,
            cancel,
        }
    }
}

impl<R: Read> Read for TrackedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.cancel
            .wait_if_paused()
            .map_err(|_| cancelled_io())?;
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.tracker.inc_bytes(n as u64);
        }
        Ok(n)
    }
}

/// Writer wrapper that tracks processed bytes and aborts promptly on cancellation.
pub struct TrackedWriter<'a, W> {
    inner: W,
    tracker: &'a ProgressTracker,
    cancel: &'a CancelToken,
}

impl<'a, W> TrackedWriter<'a, W> {
    pub fn new(inner: W, tracker: &'a ProgressTracker, cancel: &'a CancelToken) -> Self {
        Self {
            inner,
            tracker,
            cancel,
        }
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for TrackedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.cancel
            .wait_if_paused()
            .map_err(|_| cancelled_io())?;
        self.tracker.reserve_output(buf.len() as u64)?;
        let n = self.inner.write(buf)?;
        if n > 0 {
            self.tracker.inc_bytes(n as u64);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
