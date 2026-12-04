//! Cross-platform native clipboard synchronization (`arboard`) with injectable
//! [`ClipboardBackend`] abstraction and deterministic lock-serialized loopback echo suppression.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use arboard::{Clipboard, ImageData};
use tokio::sync::{Mutex, mpsc, watch};
use tracing::{debug, info};

use perigee_protocol::{ClipboardPayload, VirtualChannelMessage, WireMessage};

/// Default polling interval for local clipboard change detection.
pub const DEFAULT_CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Maximum allowed RGBA8 byte length for a synchronized clipboard image (12 MiB,
/// safely below `perigee_protocol::MAX_WIRE_FRAME_BYTES`).
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 12 * 1024 * 1024;

/// Raw RGBA8 clipboard image payload with dimension and size validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl ClipboardImage {
    /// Validates non-zero dimensions, exact RGBA8 byte length, and maximum size cap.
    pub fn validate(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            bail!(
                "Clipboard image dimensions must be non-zero (got {}x{})",
                self.width,
                self.height
            );
        }

        let expected_len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                anyhow!(
                    "Clipboard image dimensions {}x{} overflow RGBA8 byte length",
                    self.width,
                    self.height
                )
            })?;

        if self.data.len() != expected_len {
            bail!(
                "Clipboard image byte length mismatch: expected {expected_len} bytes for {}x{} RGBA8, got {}",
                self.width,
                self.height,
                self.data.len()
            );
        }

        if self.data.len() > MAX_CLIPBOARD_IMAGE_BYTES {
            bail!(
                "Clipboard image size {} bytes exceeds maximum of {MAX_CLIPBOARD_IMAGE_BYTES} bytes",
                self.data.len()
            );
        }

        Ok(())
    }
}

/// Platform-agnostic clipboard backend abstraction for OS pasteboard access and test isolation.
pub trait ClipboardBackend: Send + 'static {
    fn get_text(&mut self) -> Result<Option<String>>;
    fn set_text(&mut self, text: String) -> Result<()>;
    fn get_image(&mut self) -> Result<Option<ClipboardImage>>;
    fn set_image(&mut self, image: ClipboardImage) -> Result<()>;
}

/// Native OS clipboard backend backed by `arboard::Clipboard`.
///
/// Tolerates headless environments where `arboard::Clipboard::new()` fails by storing `None`.
pub struct SystemClipboardBackend {
    clipboard: Option<Clipboard>,
}

impl Default for SystemClipboardBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClipboardBackend {
    pub fn new() -> Self {
        let clipboard = match Clipboard::new() {
            Ok(cb) => Some(cb),
            Err(e) => {
                debug!(
                    "Native system clipboard unavailable in current headless/display environment: {e}"
                );
                None
            }
        };

        Self { clipboard }
    }
}

impl ClipboardBackend for SystemClipboardBackend {
    fn get_text(&mut self) -> Result<Option<String>> {
        let Some(cb) = self.clipboard.as_mut() else {
            return Ok(None);
        };

        match cb.get_text() {
            Ok(text) if text.is_empty() => Ok(None),
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(err) => {
                Err(anyhow::Error::from(err).context("Failed to read text from system clipboard"))
            }
        }
    }

    fn set_text(&mut self, text: String) -> Result<()> {
        let Some(cb) = self.clipboard.as_mut() else {
            return Ok(());
        };

        cb.set_text(text)
            .context("Failed to write text to system clipboard")
    }

    fn get_image(&mut self) -> Result<Option<ClipboardImage>> {
        let Some(cb) = self.clipboard.as_mut() else {
            return Ok(None);
        };

        match cb.get_image() {
            Ok(image) => {
                let width = u32::try_from(image.width).map_err(|_| {
                    anyhow!(
                        "System clipboard image width exceeds u32 range: {}",
                        image.width
                    )
                })?;
                let height = u32::try_from(image.height).map_err(|_| {
                    anyhow!(
                        "System clipboard image height exceeds u32 range: {}",
                        image.height
                    )
                })?;
                Ok(Some(ClipboardImage {
                    width,
                    height,
                    data: image.bytes.into_owned(),
                }))
            }
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(err) => {
                Err(anyhow::Error::from(err).context("Failed to read image from system clipboard"))
            }
        }
    }

    fn set_image(&mut self, image: ClipboardImage) -> Result<()> {
        let Some(cb) = self.clipboard.as_mut() else {
            return Ok(());
        };

        let img_data = ImageData {
            width: image.width as usize,
            height: image.height as usize,
            bytes: std::borrow::Cow::Owned(image.data),
        };
        cb.set_image(img_data)
            .context("Failed to write image to system clipboard")
    }
}

#[derive(Debug, Clone, Default)]
enum MemorySlot {
    #[default]
    Empty,
    Text(String),
    Image(ClipboardImage),
}

#[derive(Debug, Default)]
struct MemoryClipboardInner {
    slot: std::sync::Mutex<MemorySlot>,
    write_count: AtomicU64,
}

/// Shared handle for inspecting and mutating an in-memory clipboard in tests without touching the host OS clipboard.
#[derive(Debug, Clone, Default)]
pub struct MemoryClipboardHandle {
    inner: Arc<MemoryClipboardInner>,
}

/// In-memory [`ClipboardBackend`] implementation paired with [`MemoryClipboardHandle`].
#[derive(Debug, Clone)]
pub struct MemoryClipboardBackend {
    inner: Arc<MemoryClipboardInner>,
}

impl MemoryClipboardHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn backend(&self) -> MemoryClipboardBackend {
        MemoryClipboardBackend {
            inner: self.inner.clone(),
        }
    }

    pub fn set_text(&self, text: impl Into<String>) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = MemorySlot::Text(text.into());
    }

    pub fn get_text(&self) -> Option<String> {
        let slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            MemorySlot::Text(text) => Some(text.clone()),
            _ => None,
        }
    }

    pub fn set_image(&self, image: ClipboardImage) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = MemorySlot::Image(image);
    }

    pub fn get_image(&self) -> Option<ClipboardImage> {
        let slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            MemorySlot::Image(image) => Some(image.clone()),
            _ => None,
        }
    }

    pub fn clear(&self) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = MemorySlot::Empty;
    }

    /// Number of times [`ClipboardBackend::set_text`] or [`ClipboardBackend::set_image`] was invoked.
    pub fn write_count(&self) -> u64 {
        self.inner.write_count.load(Ordering::SeqCst)
    }
}

impl ClipboardBackend for MemoryClipboardBackend {
    fn get_text(&mut self) -> Result<Option<String>> {
        let slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            MemorySlot::Text(text) if !text.is_empty() => Ok(Some(text.clone())),
            _ => Ok(None),
        }
    }

    fn set_text(&mut self, text: String) -> Result<()> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = MemorySlot::Text(text);
        self.inner.write_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn get_image(&mut self) -> Result<Option<ClipboardImage>> {
        let slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        match &*slot {
            MemorySlot::Image(image) => Ok(Some(image.clone())),
            _ => Ok(None),
        }
    }

    fn set_image(&mut self, image: ClipboardImage) -> Result<()> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = MemorySlot::Image(image);
        self.inner.write_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Represents a local clipboard snapshot to prevent echo-back loops.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipboardContent {
    Text(String),
    ImageHash(u64),
    Files(Vec<String>),
    Empty,
}

struct ClipboardState {
    backend: Box<dyn ClipboardBackend>,
    last_content: ClipboardContent,
}

/// Cross-Platform Bi-Directional Clipboard Synchronization Manager.
pub struct ClipboardChannelHandler {
    state: Arc<Mutex<ClipboardState>>,
    poll_interval: Duration,
}

impl Default for ClipboardChannelHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardChannelHandler {
    pub fn new() -> Self {
        Self::with_backend(Box::new(SystemClipboardBackend::new()))
    }

    pub fn with_backend(backend: Box<dyn ClipboardBackend>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ClipboardState {
                backend,
                last_content: ClipboardContent::Empty,
            })),
            poll_interval: DEFAULT_CLIPBOARD_POLL_INTERVAL,
        }
    }

    pub fn new_in_memory() -> Self {
        Self::with_backend(Box::new(MemoryClipboardHandle::new().backend()))
    }

    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_millis(10));
        self
    }

    /// Spawns a cancellable background polling loop to detect local clipboard updates
    /// and emit outgoing wire messages without holding locks across `.await`.
    pub fn start_clipboard_monitor(
        &self,
        outgoing_tx: mpsc::Sender<WireMessage>,
        mut stop_rx: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let state = self.state.clone();
        let poll_interval = self.poll_interval;

        tokio::spawn(async move {
            if *stop_rx.borrow() {
                return;
            }

            let mut check_interval = tokio::time::interval(poll_interval);
            check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = check_interval.tick() => {
                        let outgoing_msg = {
                            let mut guard = state.lock().await;
                            poll_local_clipboard(&mut guard)
                        };

                        if let Some(msg) = outgoing_msg {
                            let send_fut = outgoing_tx.send(msg);
                            tokio::pin!(send_fut);
                            loop {
                                tokio::select! {
                                    biased;
                                    changed = stop_rx.changed() => {
                                        if changed.is_err() || *stop_rx.borrow() {
                                            return;
                                        }
                                    }
                                    res = &mut send_fut => {
                                        if res.is_err() {
                                            return;
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        })
    }

    /// Returns the most recently synchronized clipboard content snapshot.
    pub async fn last_content(&self) -> ClipboardContent {
        self.state.lock().await.last_content.clone()
    }

    /// Ingests incoming remote clipboard payloads and updates the local pasteboard.
    pub async fn handle_remote_clipboard(&self, payload: ClipboardPayload) -> Result<()> {
        match payload {
            ClipboardPayload::Text(text) => {
                info!(
                    text_len = text.len(),
                    "Injecting remote text into clipboard backend"
                );
                let mut guard = self.state.lock().await;
                guard.backend.set_text(text.clone())?;
                guard.last_content = ClipboardContent::Text(text);
            }
            ClipboardPayload::Image {
                width,
                height,
                format: _,
                data,
            } => {
                let image = ClipboardImage {
                    width,
                    height,
                    data,
                };
                image.validate()?;
                let hash = calculate_image_hash(&image.data);
                info!(
                    width = image.width,
                    height = image.height,
                    data_bytes = image.data.len(),
                    "Injecting remote image into clipboard backend"
                );
                let mut guard = self.state.lock().await;
                guard.backend.set_image(image)?;
                guard.last_content = ClipboardContent::ImageHash(hash);
            }
            ClipboardPayload::Files(files) => {
                info!(
                    count = files.len(),
                    "Recording remote file path list in clipboard state"
                );
                let mut guard = self.state.lock().await;
                guard.last_content = ClipboardContent::Files(files);
            }
        }

        Ok(())
    }
}

fn poll_local_clipboard(guard: &mut ClipboardState) -> Option<WireMessage> {
    match guard.backend.get_text() {
        Ok(Some(text)) if !text.is_empty() => {
            if guard.last_content != ClipboardContent::Text(text.clone()) {
                guard.last_content = ClipboardContent::Text(text.clone());
                debug!(bytes = text.len(), "Local text clipboard change detected");
                return Some(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                    ClipboardPayload::Text(text),
                )));
            }
            return None;
        }
        Ok(_) => {}
        Err(err) => {
            debug!("Failed to poll text from clipboard backend: {err:#}");
        }
    }

    match guard.backend.get_image() {
        Ok(Some(image)) => {
            if let Err(err) = image.validate() {
                debug!(
                    width = image.width,
                    height = image.height,
                    data_bytes = image.data.len(),
                    "Skipping invalid local clipboard image: {err:#}"
                );
                return None;
            }
            let hash = calculate_image_hash(&image.data);
            if guard.last_content != ClipboardContent::ImageHash(hash) {
                guard.last_content = ClipboardContent::ImageHash(hash);
                debug!(
                    width = image.width,
                    height = image.height,
                    "Local image clipboard change detected"
                );
                return Some(WireMessage::Channel(VirtualChannelMessage::Clipboard(
                    ClipboardPayload::Image {
                        width: image.width,
                        height: image.height,
                        format: String::from("raw/rgba8"),
                        data: image.data,
                    },
                )));
            }
        }
        Ok(None) => {}
        Err(err) => {
            debug!("Failed to poll image from clipboard backend: {err:#}");
        }
    }

    None
}

pub fn calculate_image_hash(data: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    pub struct MockClipboardHandler {
        pub is_suppressed: AtomicBool,
        pub last_hash: u64,
    }

    impl Default for MockClipboardHandler {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MockClipboardHandler {
        pub fn new() -> Self {
            Self {
                is_suppressed: AtomicBool::new(false),
                last_hash: 0,
            }
        }

        pub fn process_incoming_text(&mut self, text: &str) -> bool {
            let text_hash = calculate_image_hash(text.as_bytes());

            if self.is_suppressed.swap(false, Ordering::SeqCst) {
                return false;
            }

            if text_hash == self.last_hash {
                return false;
            }

            self.last_hash = text_hash;
            true
        }

        pub fn process_incoming_image(&mut self, data: &[u8]) -> bool {
            let img_hash = calculate_image_hash(data);

            if self.is_suppressed.swap(false, Ordering::SeqCst) {
                return false;
            }

            if img_hash == self.last_hash {
                return false;
            }

            self.last_hash = img_hash;
            true
        }
    }

    struct FailingClipboardBackend;

    impl ClipboardBackend for FailingClipboardBackend {
        fn get_text(&mut self) -> Result<Option<String>> {
            Err(anyhow!("simulated get_text failure"))
        }

        fn set_text(&mut self, _text: String) -> Result<()> {
            Err(anyhow!("simulated set_text failure"))
        }

        fn get_image(&mut self) -> Result<Option<ClipboardImage>> {
            Err(anyhow!("simulated get_image failure"))
        }

        fn set_image(&mut self, _image: ClipboardImage) -> Result<()> {
            Err(anyhow!("simulated set_image failure"))
        }
    }

    #[test]
    fn test_clipboard_loopback_echo_suppression() {
        let mut handler = MockClipboardHandler::new();
        assert!(handler.process_incoming_text("Hello Perigee"));
        assert!(!handler.process_incoming_text("Hello Perigee"));

        handler.is_suppressed.store(true, Ordering::SeqCst);
        assert!(!handler.process_incoming_text("External Change"));
        assert!(!handler.is_suppressed.load(Ordering::SeqCst));
    }

    #[test]
    fn test_duplicate_image_hash_filtering() {
        let mut handler = MockClipboardHandler::new();
        let frame_a = vec![255u8, 0, 128, 255, 10, 20, 30, 40];
        let frame_b = vec![0u8, 255, 64, 255, 50, 60, 70, 80];

        assert_eq!(
            calculate_image_hash(&frame_a),
            calculate_image_hash(&frame_a)
        );
        assert_ne!(
            calculate_image_hash(&frame_a),
            calculate_image_hash(&frame_b)
        );

        // First image payload passes through; identical consecutive hash is filtered
        assert!(handler.process_incoming_image(&frame_a));
        assert!(!handler.process_incoming_image(&frame_a));

        // Distinct image payload passes through; subsequent duplicate is filtered
        assert!(handler.process_incoming_image(&frame_b));
        assert!(!handler.process_incoming_image(&frame_b));
    }

    #[tokio::test]
    async fn test_clipboard_monitor_emits_local_changes_and_suppresses_remote_echo() {
        let handle = MemoryClipboardHandle::new();
        let handler = ClipboardChannelHandler::with_backend(Box::new(handle.backend()))
            .with_poll_interval(Duration::from_millis(20));

        let (tx, mut rx) = mpsc::channel(8);
        let (stop_tx, stop_rx) = watch::channel(false);
        let monitor = handler.start_clipboard_monitor(tx, stop_rx);

        // Remote text injection writes to backend once and must not echo back
        handler
            .handle_remote_clipboard(ClipboardPayload::Text(String::from("remote-1")))
            .await
            .expect("remote text injection should succeed");
        assert_eq!(handle.get_text(), Some(String::from("remote-1")));
        assert_eq!(handle.write_count(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "remote text must not echo back to outgoing_tx"
        );

        // Local text mutation emits exactly once
        handle.set_text("local-1");
        let emitted = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("monitor should emit local text update")
            .expect("channel should remain open");
        assert_eq!(
            emitted,
            WireMessage::Channel(VirtualChannelMessage::Clipboard(ClipboardPayload::Text(
                String::from("local-1")
            )))
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "unchanged local text must not emit a duplicate"
        );

        // Remote 2x2 RGBA8 image writes to backend once and must not echo back
        let remote_image = vec![10u8; 16];
        handler
            .handle_remote_clipboard(ClipboardPayload::Image {
                width: 2,
                height: 2,
                format: String::from("raw/rgba8"),
                data: remote_image.clone(),
            })
            .await
            .expect("remote image injection should succeed");
        assert_eq!(
            handle.get_image(),
            Some(ClipboardImage {
                width: 2,
                height: 2,
                data: remote_image,
            })
        );
        assert_eq!(handle.write_count(), 2);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "remote image must not echo back to outgoing_tx"
        );

        // Local 2x2 RGBA8 image mutation emits exactly once
        let local_image = vec![200u8; 16];
        handle.set_image(ClipboardImage {
            width: 2,
            height: 2,
            data: local_image.clone(),
        });
        let emitted_img = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("monitor should emit local image update")
            .expect("channel should remain open");
        assert_eq!(
            emitted_img,
            WireMessage::Channel(VirtualChannelMessage::Clipboard(ClipboardPayload::Image {
                width: 2,
                height: 2,
                format: String::from("raw/rgba8"),
                data: local_image,
            }))
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "unchanged local image must not emit a duplicate"
        );

        // Stopping via watch channel terminates the JoinHandle cleanly
        stop_tx.send(true).expect("stop_tx send should succeed");
        tokio::time::timeout(Duration::from_millis(500), monitor)
            .await
            .expect("monitor should exit promptly after stop signal")
            .expect("monitor task should not panic");
    }

    #[tokio::test]
    async fn test_handle_remote_clipboard_rejects_invalid_image_and_propagates_backend_error() {
        let handle = MemoryClipboardHandle::new();
        let handler = ClipboardChannelHandler::with_backend(Box::new(handle.backend()));

        let invalid_payloads = vec![
            // width == 0
            ClipboardPayload::Image {
                width: 0,
                height: 2,
                format: String::from("raw/rgba8"),
                data: Vec::new(),
            },
            // height == 0
            ClipboardPayload::Image {
                width: 2,
                height: 0,
                format: String::from("raw/rgba8"),
                data: Vec::new(),
            },
            // wrong data.len() for 2x2 RGBA8 (expected 16, got 12)
            ClipboardPayload::Image {
                width: 2,
                height: 2,
                format: String::from("raw/rgba8"),
                data: vec![0u8; 12],
            },
            // oversized image (2048x2048x4 = 16 MiB > MAX_CLIPBOARD_IMAGE_BYTES)
            ClipboardPayload::Image {
                width: 2048,
                height: 2048,
                format: String::from("raw/rgba8"),
                data: vec![0u8; 2048 * 2048 * 4],
            },
        ];

        for payload in invalid_payloads {
            assert!(
                handler.handle_remote_clipboard(payload).await.is_err(),
                "invalid image payload should be rejected"
            );
            assert_eq!(handler.last_content().await, ClipboardContent::Empty);
            assert_eq!(handle.write_count(), 0);
        }

        // Failing backend propagates errors without mutating last_content
        let failing_handler =
            ClipboardChannelHandler::with_backend(Box::new(FailingClipboardBackend));
        assert!(
            failing_handler
                .handle_remote_clipboard(ClipboardPayload::Text(String::from("fail-text")))
                .await
                .is_err()
        );
        assert_eq!(
            failing_handler.last_content().await,
            ClipboardContent::Empty
        );

        assert!(
            failing_handler
                .handle_remote_clipboard(ClipboardPayload::Image {
                    width: 1,
                    height: 1,
                    format: String::from("raw/rgba8"),
                    data: vec![1, 2, 3, 4],
                })
                .await
                .is_err()
        );
        assert_eq!(
            failing_handler.last_content().await,
            ClipboardContent::Empty
        );
    }

    #[tokio::test]
    async fn test_clipboard_monitor_does_not_hold_lock_across_backpressured_send() {
        let handle = MemoryClipboardHandle::new();
        let handler = ClipboardChannelHandler::with_backend(Box::new(handle.backend()))
            .with_poll_interval(Duration::from_millis(10));

        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(WireMessage::Channel(VirtualChannelMessage::Clipboard(
            ClipboardPayload::Text(String::from("prefill")),
        )))
        .expect("1-slot channel should accept initial prefill");

        let (stop_tx, stop_rx) = watch::channel(false);
        let monitor = handler.start_clipboard_monitor(tx, stop_rx);

        // Trigger a local change so the monitor blocks on outgoing_tx.send(...).await
        handle.set_text("backpressured-local");
        tokio::time::sleep(Duration::from_millis(40)).await;

        // If the monitor held the state mutex across send().await, both calls below would deadlock
        let last = tokio::time::timeout(Duration::from_millis(200), handler.last_content())
            .await
            .expect("last_content must not block while monitor send is backpressured");
        assert_eq!(
            last,
            ClipboardContent::Text(String::from("backpressured-local"))
        );

        tokio::time::timeout(
            Duration::from_millis(200),
            handler.handle_remote_clipboard(ClipboardPayload::Text(String::from(
                "remote-while-backpressured",
            ))),
        )
        .await
        .expect("handle_remote_clipboard must not block while monitor send is backpressured")
        .expect("handle_remote_clipboard should succeed");

        // Drain channel and stop monitor cleanly
        let _ = rx.recv().await;
        stop_tx.send(true).expect("stop_tx send should succeed");
        tokio::time::timeout(Duration::from_millis(500), monitor)
            .await
            .expect("monitor should exit cleanly")
            .expect("monitor task should not panic");
    }
}
