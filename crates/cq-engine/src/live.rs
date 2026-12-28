//! Live receive pipeline: one capture thread owns the SDR, everyone else shares its output.
//!
//! ```text
//! capture thread ──IqBlock──▶ DSP thread ──▶ latest spectrum/meter frame (polled)
//!   (owns SdrBackend)   │         └────────▶ 48 kHz audio chunks (bounded queue per client)
//!                       └──▶ disk thread ──▶ WAV, SigMF, instant-replay ring
//! ```
//!
//! Every hand-over is bounded. When a consumer falls behind, data is dropped and counted;
//! the capture thread never waits for DSP, disk or clients, so nothing accumulates lag.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{
    channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError,
    TrySendError,
};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cq_dsp::{IqBlock, SpectrumConfig, SpectrumEngine, WindowType};
use cq_hw::{HwError, SampleClock, SdrBackend, SigMfDataType, SigMfSink, MAX_CLOCK_LAG_S};
use cq_protocol::DeviceInfo;
use num_complex::Complex32;
use thiserror::Error;

use crate::{
    AudioChain, AudioFormat, ChannelSettings, InstantReplayBuffer, InstantReplayConfig,
    ReplayDumpSummary, WavWriter, LIVE_AUDIO_RATE_HZ,
};

/// Audio samples per [`AudioChunk`] (20 ms at 48 kHz).
pub const AUDIO_CHUNK_SAMPLES: usize = 960;

/// IQ blocks buffered between capture and DSP (~1.3 s).
///
/// Empty while the DSP keeps up, so it adds no latency. It has to hold a backlog: after a
/// stall of the host or the network, samples arrive back to back, much faster than real time,
/// and a paced source catches up on up to [`MAX_PACING_SLIP`] the same way.
const DSP_QUEUE_BLOCKS: usize = 128;

/// Blocks buffered for the disk thread (~1.3 s, enough to ride out a replay dump).
const DISK_QUEUE_BLOCKS: usize = 128;

/// Constellation points carried by a [`LiveFrame`].
const CONSTELLATION_POINTS: usize = 64;

/// I/Q component magnitude at or above which a sample counts as clipped (8-bit rails).
const CLIP_THRESHOLD: f32 = 0.999;

/// How late a paced source may run before its clock is restarted and the slip counted.
const MAX_PACING_SLIP: Duration = Duration::from_millis(200);

/// Samples discarded after retuning a real receiver: they were captured before the change.
const SETTLE_TIME_MS: u64 = 40;

/// Grace added to a command deadline before the caller gives up waiting for the reply.
const REPLY_GRACE: Duration = Duration::from_millis(500);

/// Recordings are finalized before reaching this size (WAV sizes are 32-bit).
const MAX_RECORDING_BYTES: u64 = 4_000_000_000;

/// Interval between header/metadata refreshes of files being recorded.
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(2);

/// First and longest wait between two attempts to reconnect a receiver.
const RECONNECT_FIRST: Duration = Duration::from_millis(500);
const RECONNECT_MAX: Duration = Duration::from_secs(15);

/// A receiver that ran this long before failing starts again at [`RECONNECT_FIRST`].
const STABLE_AFTER: Duration = Duration::from_secs(10);

/// How often the capture thread looks after a reconnection in progress.
const RECOVERY_POLL: Duration = Duration::from_millis(20);

/// Errors reported by [`LiveHandle`].
#[derive(Debug, Clone, Error)]
pub enum LiveError {
    #[error("source is stopped")]
    Stopped,
    #[error("{0}")]
    Source(Arc<HwError>),
    #[error("source did not respond in time")]
    Timeout,
    #[error("live pipeline has shut down")]
    Closed,
    #[error("{0}")]
    Rejected(String),
}

impl From<HwError> for LiveError {
    fn from(err: HwError) -> Self {
        Self::Source(Arc::new(err))
    }
}

/// What determines the arrival rate of samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceClock {
    /// A receiver delivers samples in real time; it is drained even while stopped so that
    /// no stale samples pile up in sockets or USB buffers.
    Device,
    /// Files and generators deliver on demand and are paced against the wall clock.
    Paced,
}

/// A source together with the parameters it was opened with.
pub struct LiveSource {
    pub backend: Box<dyn SdrBackend>,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    pub clock: SourceClock,
    /// Opens the same receiver again at a frequency and rate after it failed.
    pub reopen: Option<SourceReopener>,
}

/// Opens a receiver again after it failed, as often as needed.
pub type SourceReopener = Arc<dyn Fn(u64, u32) -> Result<LiveSource, HwError> + Send + Sync>;

impl LiveSource {
    /// Wrap `backend`, pacing recordings and the simulator to real time.
    pub fn new(backend: Box<dyn SdrBackend>, center_freq_hz: u64, sample_rate_hz: u32) -> Self {
        let clock = match backend.info().driver.as_str() {
            "sim" | "sigmf" => SourceClock::Paced,
            _ => SourceClock::Device,
        };
        Self {
            backend,
            center_freq_hz,
            sample_rate_hz,
            clock,
            reopen: None,
        }
    }

    /// Reconnect with `reopen` when this receiver stops delivering samples.
    #[must_use]
    pub fn reopenable(mut self, reopen: SourceReopener) -> Self {
        self.reopen = Some(reopen);
        self
    }
}

/// Opens a replacement source on the capture thread, after the previous one was closed.
pub type SourceOpener = Box<dyn FnOnce() -> Result<LiveSource, HwError> + Send>;

/// Tunable spectrum parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpectrumSettings {
    pub fft_size: usize,
    pub window: WindowType,
    /// Maximum number of spectrum frames computed per second.
    pub max_rate_hz: u32,
}

impl Default for SpectrumSettings {
    fn default() -> Self {
        Self {
            fft_size: 1024,
            window: WindowType::Hann,
            max_rate_hz: 50,
        }
    }
}

/// Spectrum and level measurements of the most recent samples.
#[derive(Debug, Clone)]
pub struct LiveFrame {
    /// Increases by one per computed frame.
    pub seq: u64,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    pub captured_at: Instant,
    /// FFT-shifted power per bin in dBFS.
    pub bins: Vec<f32>,
    pub noise_floor_dbfs: f32,
    /// Peak magnitude, mean power and clipping over all samples since the previous frame.
    pub peak_mag: f32,
    pub rms_dbfs: f32,
    pub clip_ratio: f32,
    /// Latest samples of the demodulated channel; empty when no channel is active.
    pub constellation: Vec<Complex32>,
}

/// Level of the demodulated VFO.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelStatus {
    pub power_dbfs: f32,
    pub snr_db: f32,
    pub squelch_open: bool,
}

/// 20 ms of 48 kHz mono audio.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    /// Consecutive while the pipeline keeps up; a jump means audio was lost.
    pub seq: u64,
    pub samples: Vec<f32>,
    pub captured_at: Instant,
    epoch: u64,
}

/// Cumulative counters; every loss in the pipeline shows up in one of them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LiveStats {
    pub captured_blocks: u64,
    pub captured_samples: u64,
    /// Blocks the DSP thread was too slow to accept.
    pub dsp_dropped_blocks: u64,
    /// IQ or audio blocks the disk thread was too slow to accept.
    pub disk_dropped_blocks: u64,
    /// Gaps reported by the receiver itself.
    pub source_discontinuities: u64,
    /// Blocks discarded because they predate a retune.
    pub settling_blocks: u64,
    /// Times a paced source could not keep up with real time.
    pub pacing_slips: u64,
    /// Audio chunks discarded because a client did not read them in time.
    pub audio_dropped_chunks: u64,
    /// IQ blocks that decoder subscriptions were too slow to accept, summed over all of them.
    pub decoder_dropped_blocks: u64,
    /// Sample rate observed over the last second of capture, 0 when unknown.
    pub measured_rate_hz: u32,
}

/// Progress of the reconnection of a failed receiver.
#[derive(Debug, Clone, Default)]
pub struct Recovery {
    /// Attempts that have failed so far.
    pub attempts: u32,
    /// Why the latest of them failed.
    pub last_attempt_error: Option<Arc<HwError>>,
}

/// State of the capture side.
#[derive(Debug, Clone)]
pub struct LiveStatus {
    /// Set only while the source is wanted and has delivered samples since it was (re)started.
    pub running: bool,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    pub device: DeviceInfo,
    /// Error that stopped the source, cleared by a successful start.
    pub last_error: Option<Arc<HwError>>,
    /// Increases with every source error, so clients can report each one once.
    pub error_count: u64,
    /// Present while the pipeline is reconnecting the receiver after `last_error`.
    pub recovery: Option<Recovery>,
    /// Why the pipeline will not reconnect after `last_error`.
    pub no_recovery: Option<&'static str>,
    /// Increases every time a failed receiver was reconnected.
    pub recoveries: u64,
}

/// Description of a finished or running recording.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingInfo {
    /// WAV file, or `.sigmf-data` of a `SigMF` pair.
    pub data_path: PathBuf,
    /// `.sigmf-meta` for `SigMF` recordings.
    pub meta_path: Option<PathBuf>,
    /// Audio frames or complex samples in the file.
    pub samples: u64,
    pub sample_rate_hz: u32,
    /// Blocks missing from the file because the disk could not keep up.
    pub dropped_blocks: u64,
    /// Why recording ended when nobody asked for it.
    pub error: Option<String>,
}

/// State of the disk thread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskStatus {
    pub audio: Option<RecordingInfo>,
    pub iq: Option<RecordingInfo>,
    pub last_audio: Option<RecordingInfo>,
    pub last_iq: Option<RecordingInfo>,
    /// Replay window length in seconds when the ring buffer exists.
    pub replay_seconds: Option<u32>,
    pub replay_buffered_samples: u64,
    pub replay_capacity_bytes: u64,
    /// Why the replay buffer was disabled by the server.
    pub replay_error: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicking holder cannot leave these plain-data structures half-updated.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One captured block, shared by every consumer of the raw IQ.
pub struct IqChunk {
    /// Consecutive while nothing is lost; a jump means blocks are missing.
    pub seq: u64,
    /// Changes whenever earlier samples stop describing the current configuration.
    pub generation: u64,
    epoch: u64,
    pub captured_at: Instant,
    /// The samples do not continue the previous block (restart or receiver gap).
    pub gap: bool,
    /// The samples are synthesized rather than received or recorded.
    pub simulated: bool,
    /// UTC time of the first sample; unknown when replaying a recording without dates.
    pub unix_s: Option<f64>,
    pub iq: IqBlock,
}

struct IqTap {
    queue: SyncSender<Arc<IqChunk>>,
    dropped: Arc<AtomicU64>,
}

/// Receiver of live IQ; dropping it ends the subscription.
pub struct IqSubscription {
    blocks: Receiver<Arc<IqChunk>>,
    dropped: Arc<AtomicU64>,
}

impl IqSubscription {
    /// Wait up to `timeout` for the next block.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Arc<IqChunk>> {
        self.blocks.recv_timeout(timeout).ok()
    }

    /// The next block that is already queued.
    pub fn try_recv(&self) -> Option<Arc<IqChunk>> {
        self.blocks.try_recv().ok()
    }

    /// Blocks lost because this subscriber was too slow.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
struct Slot {
    frame: Option<Arc<LiveFrame>>,
    channel: Option<ChannelStatus>,
}

#[derive(Default)]
struct Counters {
    captured_blocks: AtomicU64,
    captured_samples: AtomicU64,
    dsp_dropped: AtomicU64,
    disk_dropped: AtomicU64,
    source_gaps: AtomicU64,
    settling: AtomicU64,
    slips: AtomicU64,
    audio_dropped: AtomicU64,
    decoder_dropped: AtomicU64,
    measured_rate: AtomicU32,
}

fn bump(counter: &AtomicU64, by: u64) {
    counter.fetch_add(by, Ordering::Relaxed);
}

struct Shared {
    status: Mutex<LiveStatus>,
    /// Bumped whenever earlier samples stop describing the current configuration.
    generation: AtomicU64,
    slot: Mutex<Slot>,
    slot_ready: Condvar,
    channel: Mutex<Option<ChannelSettings>>,
    spectrum: Mutex<SpectrumSettings>,
    settings_version: AtomicU64,
    audio: Mutex<Vec<Arc<AudioQueue>>>,
    iq_taps: Mutex<Vec<IqTap>>,
    counters: Counters,
    disk: Mutex<DiskStatus>,
    want_iq: AtomicBool,
    /// `core:hw` of recordings of the current source.
    hw: Mutex<Option<String>>,
    want_audio: AtomicBool,
    /// Counts source stops. Recordings end when it changes, so one file never spans two runs.
    epoch: AtomicU64,
}

impl Shared {
    /// Invalidate published measurements and wake every waiter.
    fn invalidate(&self) {
        let mut slot = lock(&self.slot);
        self.generation.fetch_add(1, Ordering::SeqCst);
        *slot = Slot::default();
        self.slot_ready.notify_all();
    }

    fn stop_with(&self, error: Option<HwError>) {
        {
            let mut status = lock(&self.status);
            status.running = false;
            if let Some(err) = error {
                status.recovery = None;
                status.no_recovery = None;
                status.last_error = Some(Arc::new(err));
                status.error_count += 1;
            }
        }
        self.counters.measured_rate.store(0, Ordering::Relaxed);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.invalidate();
        for queue in lock(&self.audio).iter() {
            queue.ready.notify_all();
        }
    }
}

// --- Audio subscriptions ---

struct AudioQueue {
    chunks: Mutex<VecDeque<Arc<AudioChunk>>>,
    ready: Condvar,
    capacity: usize,
    dropped: AtomicU64,
}

impl AudioQueue {
    /// Append a chunk, discarding the oldest one when the reader is too slow.
    fn push(&self, chunk: Arc<AudioChunk>) -> bool {
        let mut chunks = lock(&self.chunks);
        let overflow = chunks.len() >= self.capacity;
        if overflow {
            chunks.pop_front();
            bump(&self.dropped, 1);
        }
        chunks.push_back(chunk);
        self.ready.notify_one();
        overflow
    }
}

/// Receiver of live audio; dropping it ends the subscription.
pub struct AudioSubscription {
    queue: Arc<AudioQueue>,
    shared: Arc<Shared>,
}

impl AudioSubscription {
    /// Wait up to `timeout` for the next chunk.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Arc<AudioChunk>> {
        let chunks = lock(&self.queue.chunks);
        let (mut chunks, _) = self
            .queue
            .ready
            .wait_timeout_while(chunks, timeout, |c| c.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        chunks.pop_front()
    }

    /// Chunks lost because this subscriber was too slow.
    pub fn dropped(&self) -> u64 {
        self.queue.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for AudioSubscription {
    fn drop(&mut self) {
        lock(&self.shared.audio).retain(|q| !Arc::ptr_eq(q, &self.queue));
    }
}

// --- Commands ---

enum SourceCommand {
    Start,
    Stop,
    Tune(u64),
    SampleRate(u32),
    Gain(Option<f32>),
    Open { opener: SourceOpener, run: bool },
}

struct CaptureRequest {
    command: SourceCommand,
    deadline: Instant,
    reply: Sender<Result<(), LiveError>>,
}

enum CaptureMessage {
    Request(CaptureRequest),
    Shutdown,
}

enum DiskCommand {
    StartAudio(PathBuf),
    StopAudio,
    StartIq(PathBuf),
    StopIq,
    Replay(Option<u32>),
    DumpReplay { stem: PathBuf, seconds: f64 },
    Shutdown,
}

enum DiskReply {
    Done,
    Recording(RecordingInfo),
    Dump(ReplayDumpSummary),
}

enum DiskMessage {
    Iq(Arc<IqChunk>),
    Audio(Arc<AudioChunk>),
    Command(DiskCommand, Sender<Result<DiskReply, String>>),
}

// --- Handle ---

/// Cloneable control and data access to a running [`LivePipeline`].
#[derive(Clone)]
pub struct LiveHandle {
    shared: Arc<Shared>,
    capture: Sender<CaptureMessage>,
    disk: SyncSender<DiskMessage>,
}

impl LiveHandle {
    fn request(&self, command: SourceCommand, timeout: Duration) -> Result<(), LiveError> {
        let deadline = Instant::now() + timeout;
        let (reply, response) = channel();
        self.capture
            .send(CaptureMessage::Request(CaptureRequest {
                command,
                deadline,
                reply,
            }))
            .map_err(|_| LiveError::Closed)?;
        // Expired requests are skipped by the capture thread, so an error here means the
        // command will not take effect later behind the caller's back.
        match response.recv_timeout(timeout + REPLY_GRACE) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(LiveError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(LiveError::Closed),
        }
    }

    pub fn start(&self, timeout: Duration) -> Result<(), LiveError> {
        self.request(SourceCommand::Start, timeout)
    }

    pub fn stop(&self, timeout: Duration) -> Result<(), LiveError> {
        self.request(SourceCommand::Stop, timeout)
    }

    pub fn tune(&self, center_freq_hz: u64, timeout: Duration) -> Result<(), LiveError> {
        self.request(SourceCommand::Tune(center_freq_hz), timeout)
    }

    pub fn set_sample_rate(&self, rate_hz: u32, timeout: Duration) -> Result<(), LiveError> {
        if self.disk_status().iq.is_some() {
            return Err(LiveError::Rejected(
                "a SigMF recording has a single sample rate; stop it first".to_string(),
            ));
        }
        self.request(SourceCommand::SampleRate(rate_hz), timeout)
    }

    /// Set manual gain in dB, or automatic gain with `None`.
    pub fn set_gain(&self, gain_db: Option<f32>, timeout: Duration) -> Result<(), LiveError> {
        self.request(SourceCommand::Gain(gain_db), timeout)
    }

    /// Close the current source and open another one; `run` also starts it.
    pub fn open_source(
        &self,
        opener: SourceOpener,
        run: bool,
        timeout: Duration,
    ) -> Result<(), LiveError> {
        self.request(SourceCommand::Open { opener, run }, timeout)
    }

    pub fn status(&self) -> LiveStatus {
        lock(&self.shared.status).clone()
    }

    pub fn stats(&self) -> LiveStats {
        let c = &self.shared.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        LiveStats {
            captured_blocks: get(&c.captured_blocks),
            captured_samples: get(&c.captured_samples),
            dsp_dropped_blocks: get(&c.dsp_dropped),
            disk_dropped_blocks: get(&c.disk_dropped),
            source_discontinuities: get(&c.source_gaps),
            settling_blocks: get(&c.settling),
            pacing_slips: get(&c.slips),
            audio_dropped_chunks: get(&c.audio_dropped),
            decoder_dropped_blocks: get(&c.decoder_dropped),
            measured_rate_hz: c.measured_rate.load(Ordering::Relaxed),
        }
    }

    /// Select the VFO to demodulate, or `None` for no audio.
    pub fn set_channel(&self, settings: Option<ChannelSettings>) {
        let mut current = lock(&self.shared.channel);
        if *current != settings {
            *current = settings;
            lock(&self.shared.slot).channel = None;
            self.shared.settings_version.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn set_spectrum(&self, settings: SpectrumSettings) {
        let mut current = lock(&self.shared.spectrum);
        if *current != settings {
            *current = settings;
            drop(current);
            self.shared.settings_version.fetch_add(1, Ordering::SeqCst);
            // Frames of the previous size must not answer the next poll.
            lock(&self.shared.slot).frame = None;
        }
    }

    /// Latest level of the demodulated VFO, `None` when it is not being received.
    pub fn channel_status(&self) -> Option<ChannelStatus> {
        lock(&self.shared.slot).channel
    }

    /// Return the most recent frame, preferring one newer than `after`.
    ///
    /// Waits up to `timeout` when no frame of the current tuning exists yet.
    pub fn latest_frame(
        &self,
        after: Option<u64>,
        timeout: Duration,
    ) -> Result<Arc<LiveFrame>, LiveError> {
        let deadline = Instant::now() + timeout;
        let mut slot = lock(&self.shared.slot);
        loop {
            {
                let status = lock(&self.shared.status);
                if !status.running {
                    return Err(status
                        .last_error
                        .clone()
                        .map_or(LiveError::Stopped, LiveError::Source));
                }
            }
            let is_new = |f: &&Arc<LiveFrame>| after.is_none_or(|seq| f.seq != seq);
            if let Some(frame) = slot.frame.as_ref().filter(is_new) {
                return Ok(Arc::clone(frame));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(LiveError::Timeout);
            }
            slot = self
                .shared
                .slot_ready
                .wait_timeout(slot, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Subscribe to live audio with a queue of `capacity` chunks (20 ms each).
    pub fn subscribe_audio(&self, capacity: usize) -> AudioSubscription {
        let queue = Arc::new(AudioQueue {
            chunks: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            ready: Condvar::new(),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
        });
        lock(&self.shared.audio).push(Arc::clone(&queue));
        AudioSubscription {
            queue,
            shared: Arc::clone(&self.shared),
        }
    }

    /// Subscribe to the raw IQ with a queue of `capacity` blocks (about 10 ms each).
    ///
    /// A full queue loses the newest block; capture never waits.
    pub fn subscribe_iq(&self, capacity: usize) -> IqSubscription {
        let (queue, blocks) = sync_channel(capacity.max(1));
        let dropped = Arc::new(AtomicU64::new(0));
        lock(&self.shared.iq_taps).push(IqTap {
            queue,
            dropped: Arc::clone(&dropped),
        });
        IqSubscription { blocks, dropped }
    }

    pub fn disk_status(&self) -> DiskStatus {
        lock(&self.shared.disk).clone()
    }

    fn disk_request(&self, command: DiskCommand) -> Result<DiskReply, LiveError> {
        let (reply, response) = channel();
        self.disk
            .send(DiskMessage::Command(command, reply))
            .map_err(|_| LiveError::Closed)?;
        response
            .recv()
            .map_err(|_| LiveError::Closed)?
            .map_err(LiveError::Rejected)
    }

    fn require_running(&self) -> Result<(), LiveError> {
        if lock(&self.shared.status).running {
            Ok(())
        } else {
            Err(LiveError::Stopped)
        }
    }

    fn recording(&self, command: DiskCommand) -> Result<RecordingInfo, LiveError> {
        match self.disk_request(command)? {
            DiskReply::Recording(info) => Ok(info),
            _ => Err(LiveError::Rejected("unexpected disk reply".to_string())),
        }
    }

    /// Record demodulated audio to a 16-bit WAV file.
    pub fn start_audio_recording(&self, path: &Path) -> Result<RecordingInfo, LiveError> {
        self.require_running()?;
        self.recording(DiskCommand::StartAudio(path.to_path_buf()))
    }

    pub fn stop_audio_recording(&self) -> Result<RecordingInfo, LiveError> {
        self.recording(DiskCommand::StopAudio)
    }

    /// Record wideband IQ to a `SigMF` pair named after `stem`.
    pub fn start_iq_recording(&self, stem: &Path) -> Result<RecordingInfo, LiveError> {
        self.require_running()?;
        self.recording(DiskCommand::StartIq(stem.to_path_buf()))
    }

    pub fn stop_iq_recording(&self) -> Result<RecordingInfo, LiveError> {
        self.recording(DiskCommand::StopIq)
    }

    /// Allocate the instant-replay ring for `seconds`, or free it with `None`.
    pub fn configure_replay(&self, seconds: Option<u32>) -> Result<(), LiveError> {
        self.disk_request(DiskCommand::Replay(seconds)).map(|_| ())
    }

    /// Write the last `seconds` of the replay ring to a `SigMF` pair named after `stem`.
    pub fn dump_replay(&self, stem: &Path, seconds: f64) -> Result<ReplayDumpSummary, LiveError> {
        let command = DiskCommand::DumpReplay {
            stem: stem.to_path_buf(),
            seconds,
        };
        match self.disk_request(command)? {
            DiskReply::Dump(summary) => Ok(summary),
            _ => Err(LiveError::Rejected("unexpected disk reply".to_string())),
        }
    }
}

/// Owner of the capture, DSP and disk threads. Dropping it finalizes open recordings.
pub struct LivePipeline {
    handle: LiveHandle,
    capture: Option<JoinHandle<()>>,
    disk: Option<JoinHandle<()>>,
}

impl LivePipeline {
    /// Take ownership of `source` and start receiving when `run` is set.
    ///
    /// A receiver must deliver a first block before it counts as running; this reads it.
    pub fn spawn(mut source: LiveSource, run: bool) -> std::io::Result<Self> {
        let first_read = if run && source.clock == SourceClock::Device {
            probe(
                source.backend.as_mut(),
                block_samples(source.sample_rate_hz, SpectrumSettings::default().fft_size),
            )
        } else {
            Ok(())
        };
        let shared = Arc::new(Shared {
            status: Mutex::new(LiveStatus {
                running: run && first_read.is_ok(),
                center_freq_hz: source.center_freq_hz,
                sample_rate_hz: source.sample_rate_hz,
                device: source.backend.info().clone(),
                last_error: None,
                error_count: 0,
                recovery: None,
                no_recovery: None,
                recoveries: 0,
            }),
            generation: AtomicU64::new(0),
            slot: Mutex::new(Slot::default()),
            slot_ready: Condvar::new(),
            channel: Mutex::new(None),
            spectrum: Mutex::new(SpectrumSettings::default()),
            settings_version: AtomicU64::new(0),
            audio: Mutex::new(Vec::new()),
            iq_taps: Mutex::new(Vec::new()),
            counters: Counters::default(),
            disk: Mutex::new(DiskStatus::default()),
            want_iq: AtomicBool::new(false),
            hw: Mutex::new(source.backend.recording_hw()),
            want_audio: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
        });
        let (capture_tx, capture_rx) = channel();
        let (dsp_tx, dsp_rx) = sync_channel(DSP_QUEUE_BLOCKS);
        let (disk_tx, disk_rx) = sync_channel(DISK_QUEUE_BLOCKS);

        let disk_worker = DiskWorker::new(Arc::clone(&shared));
        let disk = std::thread::Builder::new()
            .name("cq-disk".to_string())
            .spawn(move || disk_worker.run(&disk_rx))?;
        let dsp_worker = DspWorker::new(Arc::clone(&shared), disk_tx.clone());
        std::thread::Builder::new()
            .name("cq-dsp".to_string())
            .spawn(move || dsp_worker.run(&dsp_rx))?;
        let mut capture_worker = CaptureWorker {
            shared: Arc::clone(&shared),
            simulated: source.backend.info().driver == "sim",
            dsp_lost: false,
            source: Some(source.backend),
            clock: source.clock,
            center_freq_hz: source.center_freq_hz,
            sample_rate_hz: source.sample_rate_hz,
            running: run && first_read.is_ok(),
            want_run: run,
            failed: false,
            reopen: source.reopen,
            recovering: None,
            backoff: RECONNECT_FIRST,
            running_since: Instant::now(),
            gain: None,
            seq: 0,
            lost_block: true,
            settle_samples: 0,
            sample_clock: SampleClock::default(),
            next_due: Instant::now(),
            rate_window: (Instant::now(), 0),
            dsp: dsp_tx,
            disk: disk_tx.clone(),
        };
        if let Err(err) = first_read {
            capture_worker.fail(err);
        }
        let capture = std::thread::Builder::new()
            .name("cq-capture".to_string())
            .spawn(move || capture_worker.run(&capture_rx))?;

        Ok(Self {
            handle: LiveHandle {
                shared,
                capture: capture_tx,
                disk: disk_tx,
            },
            capture: Some(capture),
            disk: Some(disk),
        })
    }

    pub fn handle(&self) -> LiveHandle {
        self.handle.clone()
    }
}

impl std::ops::Deref for LivePipeline {
    type Target = LiveHandle;

    fn deref(&self) -> &LiveHandle {
        &self.handle
    }
}

impl Drop for LivePipeline {
    fn drop(&mut self) {
        let _ = self.handle.capture.send(CaptureMessage::Shutdown);
        // A receiver blocked in a network read may take seconds to notice. Its thread owns
        // nothing that needs saving, so do not hold up shutdown for it.
        if let Some(thread) = self.capture.take() {
            let give_up = Instant::now() + Duration::from_secs(1);
            while !thread.is_finished() && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(5));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
        let _ = self.handle.disk_request(DiskCommand::Shutdown);
        if let Some(thread) = self.disk.take() {
            let _ = thread.join();
        }
    }
}

// --- Capture thread ---

#[allow(clippy::struct_excessive_bools)] // independent flags, not a state machine
struct CaptureWorker {
    shared: Arc<Shared>,
    source: Option<Box<dyn SdrBackend>>,
    clock: SourceClock,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    /// Samples are wanted and arriving.
    running: bool,
    /// Samples are wanted, whether or not the source can deliver them now.
    want_run: bool,
    /// The source returned an error and must not be read until it is restarted.
    failed: bool,
    reopen: Option<SourceReopener>,
    recovering: Option<Reconnect>,
    /// Wait before the next reconnection attempt.
    backoff: Duration,
    running_since: Instant,
    /// Last gain the source accepted (inner `None` is automatic), restored after reconnecting.
    #[allow(clippy::option_option)] // never set, automatic and manual differ
    gain: Option<Option<f32>>,
    seq: u64,
    /// The next delivered block does not continue the previous one.
    lost_block: bool,
    /// The DSP thread missed the previous block.
    dsp_lost: bool,
    simulated: bool,
    settle_samples: u64,
    sample_clock: SampleClock,
    next_due: Instant,
    rate_window: (Instant, u64),
    dsp: SyncSender<Arc<IqChunk>>,
    disk: SyncSender<DiskMessage>,
}

/// A reconnection in progress. The source is closed in the meantime.
struct Reconnect {
    next_attempt: Instant,
    /// Result of the attempt running on its own thread, so that commands are still answered.
    pending: Option<Receiver<Result<LiveSource, HwError>>>,
}

/// ~10 ms of samples, but never less than one FFT frame.
fn block_samples(sample_rate_hz: u32, fft_size: usize) -> usize {
    (sample_rate_hz as usize / 100)
        .next_multiple_of(512)
        .clamp(1024, 65_536)
        .max(fft_size)
}

/// Check that a receiver really delivers samples: connecting to it proves nothing.
fn probe(backend: &mut dyn SdrBackend, samples: usize) -> Result<(), HwError> {
    if backend.read_block(samples)?.samples.is_empty() {
        return Err(HwError::DeviceError(
            "the source delivers no samples".to_string(),
        ));
    }
    Ok(())
}

impl CaptureWorker {
    fn run(mut self, requests: &Receiver<CaptureMessage>) {
        loop {
            self.poll_recovery();
            let readable = self.source.is_some()
                && !self.failed
                && (self.running || self.clock == SourceClock::Device);
            let message = if self.recovering.is_some() {
                match requests.recv_timeout(RECOVERY_POLL) {
                    Ok(message) => Ok(message),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => Err(TryRecvError::Disconnected),
                }
            } else if !readable {
                requests.recv().map_err(|_| TryRecvError::Disconnected)
            } else if self.clock == SourceClock::Paced {
                let wait = self.next_due.saturating_duration_since(Instant::now());
                requests.recv_timeout(wait).map_err(|e| match e {
                    RecvTimeoutError::Timeout => TryRecvError::Empty,
                    RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                })
            } else {
                requests.try_recv()
            };
            match message {
                Ok(CaptureMessage::Request(req)) => {
                    if Instant::now() <= req.deadline {
                        let result = self.apply(req.command, req.deadline);
                        let _ = req.reply.send(result);
                    }
                }
                Ok(CaptureMessage::Shutdown) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => self.read_one(),
            }
        }
    }

    /// Stop on a source error and, for a receiver that can be reopened, start reconnecting.
    fn fail(&mut self, err: HwError) {
        if self.running && self.running_since.elapsed() >= STABLE_AFTER {
            self.backoff = RECONNECT_FIRST;
        }
        self.running = false;
        self.failed = true;
        self.shared.stop_with(Some(err));
        if self.reopen.is_some() && self.clock == SourceClock::Device {
            // Close it now: a network receiver serves one client, a USB handle is dead.
            self.source = None;
            self.schedule_reconnect();
        } else {
            lock(&self.shared.status).no_recovery = Some(if self.clock == SourceClock::Device {
                "this source cannot be reopened"
            } else {
                "a recording or generator is not reconnected"
            });
        }
    }

    fn schedule_reconnect(&mut self) {
        self.recovering = Some(Reconnect {
            next_attempt: Instant::now() + self.backoff,
            pending: None,
        });
        self.backoff = (self.backoff * 2).min(RECONNECT_MAX);
        let mut status = lock(&self.shared.status);
        status.recovery.get_or_insert_with(Recovery::default);
    }

    /// Open the receiver again on its own thread, restore its settings and read from it.
    fn attempt_reconnect(&self) -> Receiver<Result<LiveSource, HwError>> {
        let (done, result) = channel();
        let Some(reopen) = self.reopen.clone() else {
            return result;
        };
        let (center, rate, gain) = (self.center_freq_hz, self.sample_rate_hz, self.gain);
        let samples = self.block_samples();
        let attempt = move || {
            let opened = reopen(center, rate).and_then(|mut source| {
                // What it opens must survive the next failure too.
                source.reopen.get_or_insert_with(|| Arc::clone(&reopen));
                if let Some(gain) = gain {
                    source.backend.set_gain(gain)?;
                }
                probe(source.backend.as_mut(), samples)?;
                Ok(source)
            });
            // Nobody listens any more when another source was opened meanwhile.
            let _ = done.send(opened);
        };
        // A failed spawn drops `done`, which the capture thread reads as a failed attempt.
        let _ = std::thread::Builder::new()
            .name("cq-reconnect".to_string())
            .spawn(attempt);
        result
    }

    fn poll_recovery(&mut self) {
        let Some(recovering) = self.recovering.as_ref() else {
            return;
        };
        match recovering.pending.as_ref().map(Receiver::try_recv) {
            None if Instant::now() >= recovering.next_attempt => {
                let pending = self.attempt_reconnect();
                if let Some(recovering) = self.recovering.as_mut() {
                    recovering.pending = Some(pending);
                }
            }
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(Ok(result)) => {
                let _ = self.finish_attempt(result);
            }
            Some(Err(TryRecvError::Disconnected)) => {
                let _ = self.finish_attempt(Err(reconnect_thread_died()));
            }
        }
    }

    fn finish_attempt(&mut self, result: Result<LiveSource, HwError>) -> Result<(), LiveError> {
        match result {
            Ok(source) => {
                self.recovering = None;
                self.failed = false;
                self.running = self.want_run;
                self.running_since = Instant::now();
                self.install(source);
                lock(&self.shared.status).recoveries += 1;
                Ok(())
            }
            Err(err) => {
                let err = Arc::new(err);
                {
                    let mut status = lock(&self.shared.status);
                    let recovery = status.recovery.get_or_insert_with(Recovery::default);
                    recovery.attempts = recovery.attempts.saturating_add(1);
                    recovery.last_attempt_error = Some(Arc::clone(&err));
                }
                self.schedule_reconnect();
                Err(LiveError::Source(err))
            }
        }
    }

    /// Reconnect now because a client asked to start, instead of waiting for the backoff.
    fn reconnect_now(&mut self, deadline: Instant) -> Result<(), LiveError> {
        let pending = self
            .recovering
            .as_mut()
            .and_then(|r| r.pending.take())
            .unwrap_or_else(|| self.attempt_reconnect());
        match pending.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => self.finish_attempt(result),
            Err(RecvTimeoutError::Disconnected) => {
                self.finish_attempt(Err(reconnect_thread_died()))
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(recovering) = self.recovering.as_mut() {
                    recovering.pending = Some(pending);
                }
                Err(LiveError::Timeout)
            }
        }
    }

    /// Publish a newly opened source. `running` must already be set.
    fn install(&mut self, opened: LiveSource) {
        self.clock = opened.clock;
        self.center_freq_hz = opened.center_freq_hz;
        self.sample_rate_hz = opened.sample_rate_hz;
        {
            let mut status = lock(&self.shared.status);
            status.device = opened.backend.info().clone();
            status.center_freq_hz = self.center_freq_hz;
            status.sample_rate_hz = self.sample_rate_hz;
            status.running = self.running;
            status.last_error = None;
            status.recovery = None;
            status.no_recovery = None;
        }
        *lock(&self.shared.hw) = opened.backend.recording_hw();
        self.sample_clock.reset();
        self.simulated = opened.backend.info().driver == "sim";
        self.reopen = opened.reopen;
        self.source = Some(opened.backend);
        self.settle();
    }

    /// Why a setting cannot be changed: there is no open source.
    fn missing(&self) -> HwError {
        let status = lock(&self.shared.status);
        HwError::Unavailable(match (&self.recovering, &status.last_error) {
            (Some(_), Some(err)) => {
                format!("the source is down ({err}) and is being reconnected")
            }
            _ => "no source is open".to_string(),
        })
    }

    fn restart_clock(&mut self) {
        self.lost_block = true;
        self.next_due = Instant::now();
        self.rate_window = (Instant::now(), 0);
    }

    fn settle(&mut self) {
        self.settle_samples = if self.clock == SourceClock::Device {
            u64::from(self.sample_rate_hz) * SETTLE_TIME_MS / 1000
        } else {
            0
        };
        self.restart_clock();
        self.shared.invalidate();
    }

    fn apply(&mut self, command: SourceCommand, deadline: Instant) -> Result<(), LiveError> {
        match command {
            SourceCommand::Start => {
                self.want_run = true;
                if self.recovering.is_some() {
                    return self.reconnect_now(deadline);
                }
                if self.source.is_none() {
                    return Err(self.missing().into());
                }
                if !self.running || self.failed {
                    let samples = self.block_samples();
                    // A receiver that failed, or was never read, has to prove itself first.
                    if self.failed && self.clock == SourceClock::Device {
                        if let Some(source) = self.source.as_mut() {
                            if let Err(err) = probe(source.as_mut(), samples) {
                                let shown = LiveError::from(err.clone());
                                self.fail(err);
                                return Err(shown);
                            }
                        }
                    }
                    self.failed = false;
                    self.running = true;
                    self.running_since = Instant::now();
                    self.restart_clock();
                    {
                        let mut status = lock(&self.shared.status);
                        status.running = true;
                        status.last_error = None;
                        status.no_recovery = None;
                    }
                    self.shared.invalidate();
                }
            }
            SourceCommand::Stop => {
                self.want_run = false;
                if self.running {
                    self.running = false;
                    self.shared.stop_with(None);
                }
            }
            SourceCommand::Tune(hz) => {
                let missing = self.missing();
                self.source.as_mut().ok_or(missing)?.tune(hz)?;
                self.center_freq_hz = hz;
                lock(&self.shared.status).center_freq_hz = hz;
                self.settle();
            }
            SourceCommand::SampleRate(rate) => {
                let missing = self.missing();
                self.source.as_mut().ok_or(missing)?.set_sample_rate(rate)?;
                self.sample_rate_hz = rate;
                lock(&self.shared.status).sample_rate_hz = rate;
                self.settle();
            }
            SourceCommand::Gain(gain) => {
                let missing = self.missing();
                self.source.as_mut().ok_or(missing)?.set_gain(gain)?;
                self.gain = Some(gain);
            }
            SourceCommand::Open { opener, run } => return self.open(opener, run),
        }
        Ok(())
    }

    fn open(&mut self, open_new: SourceOpener, run: bool) -> Result<(), LiveError> {
        // Network receivers accept a single client: close before reconnecting.
        self.source = None;
        self.reopen = None;
        self.recovering = None;
        self.running = false;
        self.want_run = run;
        self.backoff = RECONNECT_FIRST;
        self.shared.stop_with(None);
        let mut opened = match open_new() {
            Ok(opened) => opened,
            Err(err) => {
                let shown = Arc::new(err);
                let mut status = lock(&self.shared.status);
                status.last_error = Some(Arc::clone(&shown));
                status.error_count += 1;
                status.recovery = None;
                status.no_recovery = Some("the source could not be opened; start it again");
                return Err(LiveError::Source(shown));
            }
        };
        self.failed = false;
        if run && opened.clock == SourceClock::Device {
            let samples =
                block_samples(opened.sample_rate_hz, lock(&self.shared.spectrum).fft_size);
            if let Err(err) = probe(opened.backend.as_mut(), samples) {
                let shown = LiveError::from(err.clone());
                self.install(opened);
                self.fail(err);
                return Err(shown);
            }
        }
        self.running = run;
        self.running_since = Instant::now();
        self.install(opened);
        Ok(())
    }

    fn block_samples(&self) -> usize {
        block_samples(self.sample_rate_hz, lock(&self.shared.spectrum).fft_size)
    }

    fn read_one(&mut self) {
        let wanted = self.block_samples();
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let iq = match source.read_block(wanted) {
            Ok(block) => block,
            Err(err) => {
                self.fail(err);
                return;
            }
        };
        let samples = iq.samples.len() as u64;
        if samples == 0 {
            // A source returning nothing must not turn this loop into a busy wait.
            std::thread::sleep(Duration::from_millis(5));
            return;
        }
        if !self.running {
            self.sample_clock.reset();
            return;
        }
        if self.settle_samples > 0 {
            self.sample_clock.reset();
            self.settle_samples = self.settle_samples.saturating_sub(samples);
            bump(&self.shared.counters.settling, 1);
            return;
        }
        let unix_s = self
            .sample_clock
            .date(source.as_ref(), &iq, Some(MAX_CLOCK_LAG_S));
        self.pace(samples);
        self.measure_rate(samples);
        self.publish(iq, unix_s);
    }

    fn pace(&mut self, samples: u64) {
        if self.clock != SourceClock::Paced {
            return;
        }
        let now = Instant::now();
        if now.saturating_duration_since(self.next_due) > MAX_PACING_SLIP {
            bump(&self.shared.counters.slips, 1);
            self.next_due = now;
        }
        self.next_due += Duration::from_secs_f64(samples as f64 / f64::from(self.sample_rate_hz));
    }

    fn measure_rate(&mut self, samples: u64) {
        self.rate_window.1 += samples;
        let elapsed = self.rate_window.0.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let rate = self.rate_window.1 as f64 / elapsed.as_secs_f64();
            self.shared
                .counters
                .measured_rate
                .store(rate.round() as u32, Ordering::Relaxed);
            self.rate_window = (Instant::now(), 0);
        }
    }

    fn publish(&mut self, mut iq: IqBlock, unix_s: Option<f64>) {
        let counters = &self.shared.counters;
        bump(&counters.captured_blocks, 1);
        bump(&counters.captured_samples, iq.samples.len() as u64);
        // In a paced source the only break is a looping recording starting again: the decoders
        // must see it (below), but nothing was lost.
        if iq.discontinuity && self.clock == SourceClock::Device {
            bump(&counters.source_gaps, 1);
        }
        // Recordings may switch frequency between capture segments.
        if iq.center_freq_hz != self.center_freq_hz {
            self.center_freq_hz = iq.center_freq_hz;
            lock(&self.shared.status).center_freq_hz = iq.center_freq_hz;
            self.shared.invalidate();
        }
        iq.sample_rate_hz = self.sample_rate_hz;
        let gap = iq.discontinuity || self.lost_block;
        iq.discontinuity = gap || self.dsp_lost;
        let block = Arc::new(IqChunk {
            seq: self.seq,
            generation: self.shared.generation.load(Ordering::SeqCst),
            epoch: self.shared.epoch.load(Ordering::SeqCst),
            captured_at: Instant::now(),
            gap,
            simulated: self.simulated,
            unix_s,
            iq,
        });
        self.seq += 1;
        if self.shared.want_iq.load(Ordering::Relaxed) {
            send_to_disk(&self.disk, DiskMessage::Iq(Arc::clone(&block)), counters);
        }
        self.lost_block = false;
        lock(&self.shared.iq_taps).retain(|tap| match tap.queue.try_send(Arc::clone(&block)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                bump(&tap.dropped, 1);
                bump(&counters.decoder_dropped, 1);
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        });
        self.dsp_lost = match self.dsp.try_send(block) {
            Ok(()) => false,
            Err(TrySendError::Full(_)) => {
                bump(&counters.dsp_dropped, 1);
                true
            }
            Err(TrySendError::Disconnected(_)) => true,
        };
    }
}

fn reconnect_thread_died() -> HwError {
    HwError::Unavailable("the reconnection thread stopped unexpectedly".to_string())
}

fn send_to_disk(disk: &SyncSender<DiskMessage>, message: DiskMessage, counters: &Counters) {
    if let Err(TrySendError::Full(_)) = disk.try_send(message) {
        bump(&counters.disk_dropped, 1);
    }
}

// --- DSP thread ---

/// Level statistics accumulated between two spectrum frames.
#[derive(Default)]
struct Meter {
    samples: u64,
    clipped: u64,
    peak_sq: f32,
    power: f64,
}

impl Meter {
    fn add(&mut self, samples: &[Complex32]) {
        for s in samples {
            let p = s.re * s.re + s.im * s.im;
            if !p.is_finite() {
                self.clipped += 1;
                continue;
            }
            if s.re.abs() >= CLIP_THRESHOLD || s.im.abs() >= CLIP_THRESHOLD {
                self.clipped += 1;
            }
            self.peak_sq = self.peak_sq.max(p);
            self.power += f64::from(p);
        }
        self.samples += samples.len() as u64;
    }

    fn rms_dbfs(&self) -> f32 {
        let mean = self.power / self.samples.max(1) as f64;
        ((10.0 * mean.max(1.0e-12).log10()) as f32).max(cq_dsp::DBFS_FLOOR)
    }
}

struct DspWorker {
    shared: Arc<Shared>,
    disk: SyncSender<DiskMessage>,
    generation: Option<u64>,
    settings_version: u64,
    spectrum: SpectrumSettings,
    engine: SpectrumEngine,
    channel: Option<ChannelSettings>,
    chain: Option<AudioChain>,
    meter: Meter,
    samples_until_frame: u64,
    noise_floor_dbfs: Option<f32>,
    frame_seq: u64,
    audio: Vec<f32>,
    audio_seq: u64,
}

fn new_engine(settings: SpectrumSettings) -> SpectrumEngine {
    SpectrumEngine::new(SpectrumConfig {
        fft_size: settings.fft_size,
        window: settings.window,
        avg_alpha: 0.0,
        offset_db: 0.0,
    })
}

/// Equivalent noise bandwidth of an analysis window, in bins.
fn window_enbw(window: WindowType) -> f64 {
    match window {
        WindowType::Rectangular => 1.0,
        WindowType::Hann => 1.5,
        WindowType::BlackmanHarris => 2.0,
        WindowType::FlatTop => 3.77,
    }
}

impl DspWorker {
    fn new(shared: Arc<Shared>, disk: SyncSender<DiskMessage>) -> Self {
        let spectrum = *lock(&shared.spectrum);
        Self {
            shared,
            disk,
            generation: None,
            settings_version: 0,
            spectrum,
            engine: new_engine(spectrum),
            channel: None,
            chain: None,
            meter: Meter::default(),
            samples_until_frame: 0,
            noise_floor_dbfs: None,
            frame_seq: 0,
            audio: Vec::with_capacity(4 * AUDIO_CHUNK_SAMPLES),
            audio_seq: 0,
        }
    }

    fn run(mut self, blocks: &Receiver<Arc<IqChunk>>) {
        while let Ok(block) = blocks.recv() {
            // Queued samples from before a retune must not be shown under the new label.
            if block.generation == self.shared.generation.load(Ordering::SeqCst) {
                self.refresh_settings(&block);
                self.process(&block);
            }
        }
    }

    fn refresh_settings(&mut self, block: &IqChunk) {
        let version = self.shared.settings_version.load(Ordering::SeqCst);
        let retuned = self.generation != Some(block.generation);
        if !retuned && version == self.settings_version {
            return;
        }
        self.settings_version = version;
        let spectrum = *lock(&self.shared.spectrum);
        if spectrum != self.spectrum {
            self.spectrum = spectrum;
            self.engine = new_engine(spectrum);
            self.samples_until_frame = 0;
        }
        if retuned {
            self.generation = Some(block.generation);
            self.meter = Meter::default();
            self.samples_until_frame = 0;
            self.noise_floor_dbfs = None;
            self.audio.clear();
        }
        let channel = *lock(&self.shared.channel);
        if retuned || channel != self.channel {
            self.channel = channel;
            self.chain = channel.and_then(|c| {
                AudioChain::new(&c, block.iq.center_freq_hz, block.iq.sample_rate_hz).ok()
            });
        }
    }

    fn process(&mut self, block: &IqChunk) {
        let samples = &block.iq.samples;
        self.meter.add(samples);

        let reading = self
            .chain
            .as_mut()
            .map(|chain| chain.process(&block.iq, &mut self.audio));

        let due = self.samples_until_frame <= samples.len() as u64;
        let frame = if due && samples.len() >= self.spectrum.fft_size {
            self.samples_until_frame =
                u64::from(block.iq.sample_rate_hz / self.spectrum.max_rate_hz.max(1));
            Some(self.build_frame(block))
        } else {
            self.samples_until_frame = self
                .samples_until_frame
                .saturating_sub(samples.len() as u64);
            None
        };
        self.publish(frame, reading.map(|r| self.channel_status(r, block)), block);
        self.emit_audio(block);
    }

    fn channel_status(&self, reading: crate::ChannelReading, block: &IqChunk) -> ChannelStatus {
        let snr_db = match (self.noise_floor_dbfs, self.channel) {
            (Some(floor), Some(channel)) => {
                let bin_hz = f64::from(block.iq.sample_rate_hz) / self.spectrum.fft_size as f64
                    * window_enbw(self.spectrum.window);
                let noise =
                    f64::from(floor) + 10.0 * (f64::from(channel.bandwidth_hz) / bin_hz).log10();
                (f64::from(reading.power_dbfs) - noise).max(0.0) as f32
            }
            _ => 0.0,
        };
        ChannelStatus {
            power_dbfs: reading.power_dbfs,
            snr_db,
            squelch_open: reading.squelch_open,
        }
    }

    fn build_frame(&mut self, block: &IqChunk) -> LiveFrame {
        let samples = &block.iq.samples;
        let newest = &samples[samples.len().saturating_sub(self.spectrum.fft_size)..];
        let bins = self.engine.process_block(newest).to_vec();
        let noise_floor_dbfs = self.engine.noise_floor_dbfs();
        self.noise_floor_dbfs = Some(noise_floor_dbfs);
        let meter = std::mem::take(&mut self.meter);
        let constellation = self.chain.as_ref().map_or_else(Vec::new, |chain| {
            let iq = chain.channel_iq();
            iq[iq.len().saturating_sub(CONSTELLATION_POINTS)..].to_vec()
        });
        let seq = self.frame_seq;
        self.frame_seq += 1;
        LiveFrame {
            seq,
            center_freq_hz: block.iq.center_freq_hz,
            sample_rate_hz: block.iq.sample_rate_hz,
            captured_at: block.captured_at,
            bins,
            noise_floor_dbfs,
            peak_mag: meter.peak_sq.sqrt(),
            rms_dbfs: meter.rms_dbfs(),
            clip_ratio: meter.clipped as f32 / meter.samples.max(1) as f32,
            constellation,
        }
    }

    fn publish(&self, frame: Option<LiveFrame>, channel: Option<ChannelStatus>, block: &IqChunk) {
        let mut slot = lock(&self.shared.slot);
        // Checked under the slot lock: `invalidate` bumps the generation while holding it.
        if self.shared.generation.load(Ordering::SeqCst) != block.generation {
            return;
        }
        if self.settings_version == self.shared.settings_version.load(Ordering::SeqCst) {
            slot.channel = channel;
            if let Some(frame) = frame {
                slot.frame = Some(Arc::new(frame));
                self.shared.slot_ready.notify_all();
            }
        }
    }

    fn emit_audio(&mut self, block: &IqChunk) {
        let mut start = 0;
        while self.audio.len() - start >= AUDIO_CHUNK_SAMPLES {
            let chunk = Arc::new(AudioChunk {
                seq: self.audio_seq,
                samples: self.audio[start..start + AUDIO_CHUNK_SAMPLES].to_vec(),
                captured_at: block.captured_at,
                epoch: block.epoch,
            });
            self.audio_seq += 1;
            start += AUDIO_CHUNK_SAMPLES;
            if self.shared.want_audio.load(Ordering::Relaxed) {
                send_to_disk(
                    &self.disk,
                    DiskMessage::Audio(Arc::clone(&chunk)),
                    &self.shared.counters,
                );
            }
            for queue in lock(&self.shared.audio).iter() {
                if queue.push(Arc::clone(&chunk)) {
                    bump(&self.shared.counters.audio_dropped, 1);
                }
            }
        }
        self.audio.drain(..start);
    }
}

// --- Disk thread ---

struct ActiveRecording<W> {
    writer: W,
    info: RecordingInfo,
    next_seq: Option<u64>,
}

impl<W> ActiveRecording<W> {
    fn new(writer: W, data_path: PathBuf, meta_path: Option<PathBuf>, sample_rate_hz: u32) -> Self {
        Self {
            writer,
            info: RecordingInfo {
                data_path,
                meta_path,
                samples: 0,
                sample_rate_hz,
                dropped_blocks: 0,
                error: None,
            },
            next_seq: None,
        }
    }

    fn track(&mut self, seq: u64) {
        if let Some(expected) = self.next_seq {
            self.info.dropped_blocks += seq.saturating_sub(expected);
        }
        self.next_seq = Some(seq + 1);
    }
}

struct ReplayRing {
    buffer: InstantReplayBuffer,
    seconds: u32,
    generation: u64,
    rate_hz: u32,
    datatype: SigMfDataType,
}

struct DiskWorker {
    shared: Arc<Shared>,
    audio: Option<ActiveRecording<WavWriter>>,
    iq: Option<ActiveRecording<SigMfSink>>,
    replay: Option<ReplayRing>,
    epoch: u64,
    last_checkpoint: Instant,
}

impl DiskWorker {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            audio: None,
            iq: None,
            replay: None,
            epoch: 0,
            last_checkpoint: Instant::now(),
        }
    }

    fn run(mut self, messages: &Receiver<DiskMessage>) {
        loop {
            match messages.recv_timeout(Duration::from_millis(50)) {
                Ok(DiskMessage::Iq(block)) => {
                    self.enter_epoch(block.epoch);
                    self.write_iq(&block);
                }
                Ok(DiskMessage::Audio(chunk)) => {
                    self.enter_epoch(chunk.epoch);
                    self.write_audio(&chunk);
                }
                Ok(DiskMessage::Command(DiskCommand::Shutdown, reply)) => {
                    self.finish_all();
                    let _ = reply.send(Ok(DiskReply::Done));
                    return;
                }
                Ok(DiskMessage::Command(command, reply)) => {
                    self.enter_epoch(self.shared.epoch.load(Ordering::SeqCst));
                    let result = self.execute(command);
                    self.publish_status();
                    let _ = reply.send(result);
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.enter_epoch(self.shared.epoch.load(Ordering::SeqCst));
                    self.publish_status();
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.finish_all();
                    return;
                }
            }
            if self.last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {
                self.last_checkpoint = Instant::now();
                self.checkpoint();
                self.publish_status();
            }
        }
    }

    /// Finish recordings that belong to an earlier run of the source.
    fn enter_epoch(&mut self, epoch: u64) {
        if epoch > self.epoch {
            self.epoch = epoch;
            let reason = Some("source stopped".to_string());
            let _ = self.finish_audio(reason.clone());
            let _ = self.finish_iq(reason);
        }
    }

    fn finish_all(&mut self) {
        let _ = self.finish_audio(None);
        let _ = self.finish_iq(None);
        self.replay = None;
        self.publish_status();
    }

    fn publish_status(&self) {
        self.shared
            .want_audio
            .store(self.audio.is_some(), Ordering::Relaxed);
        self.shared.want_iq.store(
            self.iq.is_some() || self.replay.is_some(),
            Ordering::Relaxed,
        );
        let mut status = lock(&self.shared.disk);
        status.audio = self.audio.as_ref().map(|r| r.info.clone());
        status.iq = self.iq.as_ref().map(|r| r.info.clone());
        status.replay_seconds = self.replay.as_ref().map(|r| r.seconds);
        status.replay_buffered_samples = self
            .replay
            .as_ref()
            .map_or(0, |r| r.buffer.buffered_samples() as u64);
        status.replay_capacity_bytes = self
            .replay
            .as_ref()
            .map_or(0, |r| r.buffer.capacity_bytes() as u64);
    }

    fn write_audio(&mut self, chunk: &AudioChunk) {
        let Some(rec) = self.audio.as_mut().filter(|_| chunk.epoch == self.epoch) else {
            return;
        };
        rec.track(chunk.seq);
        let error = match rec.writer.write_samples(&chunk.samples) {
            Ok(()) => (u64::from(rec.writer.data_bytes_written()) > MAX_RECORDING_BYTES)
                .then(|| "maximum file size reached".to_string()),
            Err(err) => Some(err.to_string()),
        };
        rec.info.samples = rec.writer.frames_written();
        if error.is_some() {
            let _ = self.finish_audio(error);
            self.publish_status();
        }
    }

    fn write_iq(&mut self, block: &IqChunk) {
        if let Some(rec) = self.iq.as_mut().filter(|_| block.epoch == self.epoch) {
            rec.track(block.seq);
            let error = match rec.writer.write_block(&block.iq, block.unix_s) {
                Ok(()) => (rec.writer.bytes_written() > MAX_RECORDING_BYTES)
                    .then(|| "maximum file size reached".to_string()),
                Err(err) => Some(err.to_string()),
            };
            rec.info.samples = rec.writer.samples_written();
            if error.is_some() {
                let _ = self.finish_iq(error);
                self.publish_status();
            }
        }
        let Some(ring) = self.replay.as_mut() else {
            return;
        };
        if ring.generation != block.generation {
            // One dump has a single frequency and rate, so history restarts here.
            ring.generation = block.generation;
            ring.buffer.set_hw(lock(&self.shared.hw).clone());
            let datatype = replay_datatype(&lock(&self.shared.status).device);
            if ring.rate_hz == block.iq.sample_rate_hz && ring.datatype == datatype {
                ring.buffer.clear();
            } else {
                let seconds = ring.seconds;
                self.replay = None;
                if let Err(err) = self.allocate_replay(seconds) {
                    lock(&self.shared.disk).replay_error = Some(err);
                    self.publish_status();
                }
            }
        }
        if let Some(ring) = self.replay.as_mut() {
            ring.buffer.push_block(&block.iq, block.unix_s);
        }
    }

    fn checkpoint(&mut self) {
        let audio_error = self
            .audio
            .as_mut()
            .and_then(|r| r.writer.checkpoint().err());
        if let Some(err) = audio_error {
            let _ = self.finish_audio(Some(err.to_string()));
        }
        let iq_error = self.iq.as_mut().and_then(|r| r.writer.flush_meta().err());
        if let Some(err) = iq_error {
            let _ = self.finish_iq(Some(err.to_string()));
        }
    }

    fn finish_audio(&mut self, reason: Option<String>) -> Result<RecordingInfo, String> {
        let rec = self.audio.take().ok_or("audio recording is not active")?;
        let mut info = rec.info;
        info.error = reason;
        let result = rec.writer.finalize();
        if let Err(err) = &result {
            info.error = Some(err.to_string());
        }
        lock(&self.shared.disk).last_audio = Some(info.clone());
        result.map(|_| info).map_err(|e| e.to_string())
    }

    fn finish_iq(&mut self, reason: Option<String>) -> Result<RecordingInfo, String> {
        let rec = self.iq.take().ok_or("SigMF recording is not active")?;
        let mut info = rec.info;
        info.error = reason;
        let result = rec.writer.finish();
        if let Err(err) = &result {
            info.error = Some(err.to_string());
        }
        lock(&self.shared.disk).last_iq = Some(info.clone());
        result.map(|_| info).map_err(|e| e.to_string())
    }

    fn allocate_replay(&mut self, seconds: u32) -> Result<(), String> {
        let status = lock(&self.shared.status).clone();
        let datatype = replay_datatype(&status.device);
        let mut buffer = InstantReplayBuffer::new(InstantReplayConfig::new(
            seconds,
            status.sample_rate_hz,
            status.center_freq_hz,
            datatype,
        ))
        .map_err(|e| e.to_string())?;
        buffer.set_hw(lock(&self.shared.hw).clone());
        self.replay = Some(ReplayRing {
            buffer,
            seconds,
            generation: self.shared.generation.load(Ordering::SeqCst),
            rate_hz: status.sample_rate_hz,
            datatype,
        });
        Ok(())
    }

    fn execute(&mut self, command: DiskCommand) -> Result<DiskReply, String> {
        match command {
            DiskCommand::StartAudio(path) => {
                if self.audio.is_some() {
                    return Err("audio recording is already active".to_string());
                }
                let writer = WavWriter::create(&path, LIVE_AUDIO_RATE_HZ, 1, AudioFormat::WavPcm16)
                    .map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
                let rec = ActiveRecording::new(writer, path, None, LIVE_AUDIO_RATE_HZ);
                let info = rec.info.clone();
                self.audio = Some(rec);
                Ok(DiskReply::Recording(info))
            }
            DiskCommand::StopAudio => self.finish_audio(None).map(DiskReply::Recording),
            DiskCommand::StartIq(stem) => {
                if self.iq.is_some() {
                    return Err("SigMF recording is already active".to_string());
                }
                let status = lock(&self.shared.status).clone();
                let datatype = if is_eight_bit(&status.device) {
                    SigMfDataType::Cu8
                } else {
                    SigMfDataType::Cf32Le
                };
                let mut sink = SigMfSink::create(
                    &stem,
                    datatype,
                    status.sample_rate_hz,
                    status.center_freq_hz,
                )
                .map_err(|e| e.to_string())?;
                if let Some(hw) = lock(&self.shared.hw).clone() {
                    sink.set_hw(hw);
                }
                sink.flush_meta().map_err(|e| e.to_string())?;
                let paths = sink.paths().clone();
                let rec =
                    ActiveRecording::new(sink, paths.data, Some(paths.meta), status.sample_rate_hz);
                let info = rec.info.clone();
                self.iq = Some(rec);
                Ok(DiskReply::Recording(info))
            }
            DiskCommand::StopIq => self.finish_iq(None).map(DiskReply::Recording),
            DiskCommand::Replay(seconds) => {
                lock(&self.shared.disk).replay_error = None;
                // Free the old ring first so that two never exist at once.
                self.replay = None;
                if let Some(seconds) = seconds {
                    self.allocate_replay(seconds)?;
                }
                Ok(DiskReply::Done)
            }
            DiskCommand::DumpReplay { stem, seconds } => self
                .replay
                .as_ref()
                .ok_or("instant replay is not enabled")?
                .buffer
                .dump_last(&stem, seconds, Some("replay"))
                .map(DiskReply::Dump)
                .map_err(|e| e.to_string()),
            DiskCommand::Shutdown => Ok(DiskReply::Done),
        }
    }
}

/// 8-bit receivers are buffered losslessly; everything else as 16-bit integers.
fn replay_datatype(device: &DeviceInfo) -> SigMfDataType {
    if is_eight_bit(device) {
        SigMfDataType::Cu8
    } else {
        SigMfDataType::Ci16Le
    }
}

fn is_eight_bit(device: &DeviceInfo) -> bool {
    device.driver.starts_with("rtl")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use cq_dsp::DeEmphasis;
    use cq_hw::{now_unix_s, SigMfSource, SimCarrier, SimDevice};

    use super::*;
    use crate::LiveMode;

    const RATE: u32 = 256_000;
    const CENTER: u64 = 145_000_000;
    const WAIT: Duration = Duration::from_secs(3);

    fn fm_source(tone_hz: f64) -> LiveSource {
        let sim = SimDevice::new(CENTER, RATE)
            .with_noise_floor_dbfs(-60.0)
            .with_carriers(vec![SimCarrier::Fm {
                offset_hz: 20_000.0,
                amp: 0.3,
                mod_freq_hz: tone_hz,
                deviation_hz: 2_500.0,
            }]);
        LiveSource::new(Box::new(sim), CENTER, RATE)
    }

    fn nfm(offset_hz: f64, squelch_dbfs: Option<f32>) -> ChannelSettings {
        ChannelSettings {
            offset_hz,
            mode: LiveMode::Nfm,
            bandwidth_hz: 12_500,
            squelch_dbfs,
            de_emphasis: DeEmphasis::Eu50us,
        }
    }

    fn collect(sub: &AudioSubscription, chunks: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..chunks {
            out.extend_from_slice(&sub.recv_timeout(WAIT).expect("audio chunk").samples);
        }
        out
    }

    fn dominant_hz(audio: &[f32]) -> f64 {
        let n = audio.len();
        let mut best = (0.0, 0.0);
        for step in 1..160 {
            let f = f64::from(step) * 25.0;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &x) in audio.iter().enumerate() {
                let p = std::f64::consts::TAU * f * i as f64 / 48_000.0;
                re += f64::from(x) * p.cos();
                im += f64::from(x) * p.sin();
            }
            let mag = re.hypot(im) / n as f64;
            if mag > best.1 {
                best = (f, mag);
            }
        }
        best.0
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("cq_live_{tag}_{}_{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Receiver double: real-time producer whose blocks carry an increasing counter.
    struct Radio {
        info: DeviceInfo,
        rate: u32,
        center: u64,
        due: Instant,
        fail_after: Option<usize>,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Radio {
        fn new(fail_after: Option<usize>) -> (Self, Arc<Mutex<Vec<String>>>) {
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut info = SimDevice::new(CENTER, RATE).info().clone();
            info.driver = "test-radio".to_string();
            let radio = Self {
                info,
                rate: RATE,
                center: CENTER,
                due: Instant::now(),
                fail_after,
                log: Arc::clone(&log),
            };
            (radio, log)
        }

        fn record(&self, entry: String) {
            self.log.lock().expect("log").push(entry);
        }
    }

    impl SdrBackend for Radio {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn tune(&mut self, hz: u64) -> Result<(), HwError> {
            self.record(format!("tune {hz}"));
            self.center = hz;
            Ok(())
        }
        fn set_sample_rate(&mut self, rate: u32) -> Result<(), HwError> {
            self.record(format!("rate {rate}"));
            self.rate = rate;
            Ok(())
        }
        fn set_gain(&mut self, gain: Option<f32>) -> Result<(), HwError> {
            self.record(format!("gain {gain:?}"));
            Ok(())
        }
        fn read_block(&mut self, n: usize) -> Result<IqBlock, HwError> {
            if let Some(left) = self.fail_after.as_mut() {
                if *left == 0 {
                    return Err(HwError::Io("connection reset".to_string()));
                }
                *left -= 1;
            }
            self.due += Duration::from_secs_f64(n as f64 / f64::from(self.rate));
            std::thread::sleep(self.due.saturating_duration_since(Instant::now()));
            let samples = vec![Complex32::new(0.1, 0.0); n];
            Ok(IqBlock::new(samples, self.center, self.rate, 0, 0, false))
        }
    }

    #[test]
    fn fm_tone_reaches_every_subscriber_identically_and_in_real_time() {
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.set_channel(Some(nfm(20_000.0, Some(-40.0))));
        let (a, b) = (live.subscribe_audio(100), live.subscribe_audio(100));
        let _ = collect(&a, 5);
        let started = Instant::now();
        let audio = collect(&a, 25);
        let took = started.elapsed();
        assert!((dominant_hz(&audio) - 1_000.0).abs() < 30.0);
        assert!(
            (Duration::from_millis(400)..Duration::from_millis(1_200)).contains(&took),
            "0.5 s of audio took {took:?}"
        );
        // `b` may have joined one chunk later, so align on sequence numbers.
        let first_b = b.recv_timeout(WAIT).expect("b");
        let c = live.subscribe_audio(100);
        let from_c = c.recv_timeout(WAIT).expect("c");
        let mut from_b = first_b;
        while from_b.seq < from_c.seq {
            from_b = b.recv_timeout(WAIT).expect("b");
        }
        assert!(Arc::ptr_eq(&from_b, &from_c));
        let status = live.channel_status().expect("channel");
        assert!(status.squelch_open);
        // Amplitude 0.3 is -10.5 dBFS.
        assert!((status.power_dbfs + 10.5).abs() < 1.0, "{status:?}");
        assert!(status.snr_db > 30.0, "{status:?}");
    }

    #[test]
    fn squelch_mutes_an_empty_channel_and_retuning_the_vfo_opens_it() {
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.set_channel(Some(nfm(-60_000.0, Some(-40.0))));
        let sub = live.subscribe_audio(50);
        assert!(collect(&sub, 10).iter().all(|&x| x == 0.0));
        assert!(!live.channel_status().expect("channel").squelch_open);
        live.set_channel(Some(nfm(20_000.0, Some(-40.0))));
        let _ = collect(&sub, 10);
        assert!((dominant_hz(&collect(&sub, 10)) - 1_000.0).abs() < 60.0);
    }

    #[test]
    fn commands_reach_the_device_and_frames_follow_the_tuning() {
        let (radio, log) = Radio::new(None);
        let live = LivePipeline::spawn(LiveSource::new(Box::new(radio), CENTER, RATE), true)
            .expect("spawn");
        assert_eq!(
            live.latest_frame(None, WAIT).expect("frame").center_freq_hz,
            CENTER
        );
        live.set_gain(Some(22.9), WAIT).expect("gain");
        live.set_gain(None, WAIT).expect("agc");
        live.tune(433_000_000, WAIT).expect("tune");
        assert_eq!(
            live.latest_frame(None, WAIT).expect("frame").center_freq_hz,
            433_000_000
        );
        live.set_sample_rate(512_000, WAIT).expect("rate");
        assert_eq!(
            live.latest_frame(None, WAIT).expect("frame").sample_rate_hz,
            512_000
        );
        assert_eq!(
            *log.lock().expect("log"),
            [
                "gain Some(22.9)",
                "gain None",
                "tune 433000000",
                "rate 512000"
            ]
        );
        assert!(live.stats().settling_blocks > 0);
        live.stop(WAIT).expect("stop");
        assert!(matches!(
            live.latest_frame(None, WAIT),
            Err(LiveError::Stopped)
        ));
        live.start(WAIT).expect("start");
        live.latest_frame(None, WAIT).expect("frame after restart");
    }

    #[test]
    fn a_backlog_delivered_at_once_reaches_the_dsp_whole() {
        const BURST: usize = 100;
        let (mut radio, _) = Radio::new(None);
        // One second of samples is already waiting, as after a stall of the host or network.
        radio.due = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("uptime");
        let live = LivePipeline::spawn(LiveSource::new(Box::new(radio), CENTER, RATE), false)
            .expect("spawn");
        live.set_channel(Some(nfm(0.0, None)));
        let audio = live.subscribe_audio(4 * BURST);
        live.start(WAIT).expect("start");
        let samples = collect(&audio, BURST);
        assert_eq!(samples.len(), BURST * AUDIO_CHUNK_SAMPLES);
        assert_eq!(live.stats().dsp_dropped_blocks, 0);
    }

    #[test]
    fn a_reader_that_never_reads_loses_audio_without_slowing_capture() {
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.set_channel(Some(nfm(20_000.0, None)));
        let slow = live.subscribe_audio(3);
        let healthy = live.subscribe_audio(100);
        let (started, before) = (Instant::now(), live.stats().captured_samples);
        let _ = collect(&healthy, 30);
        let captured = (live.stats().captured_samples - before) as f64;
        let expected = started.elapsed().as_secs_f64() * f64::from(RATE);
        assert!(
            (captured / expected - 1.0).abs() < 0.25,
            "captured {captured} of {expected} samples"
        );
        assert_eq!(healthy.dropped(), 0);
        assert!(slow.dropped() >= 20, "{}", slow.dropped());
        // What remains queued is recent, not the start of the stream.
        let newest = healthy.recv_timeout(WAIT).expect("healthy").seq;
        assert!(newest - slow.recv_timeout(WAIT).expect("slow").seq <= 6);
    }

    #[test]
    fn a_slow_iq_subscriber_loses_blocks_without_slowing_capture() {
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        let slow = live.subscribe_iq(2);
        let keeping_up = live.subscribe_iq(64);
        let mut last = None;
        for _ in 0..50 {
            let block = keeping_up
                .recv_timeout(Duration::from_secs(1))
                .expect("block");
            assert!(last.is_none_or(|seq| block.seq == seq + 1), "gap");
            assert_eq!(block.simulated, live.status().device.driver == "sim");
            last = Some(block.seq);
        }
        assert_eq!(keeping_up.dropped(), 0);
        assert!(slow.dropped() > 30, "{}", slow.dropped());
        assert_eq!(live.stats().decoder_dropped_blocks, slow.dropped());
        // The two queued blocks are the oldest; the loss shows as a jump in `seq` after them.
        let first = slow.try_recv().expect("first").seq;
        assert_eq!(slow.try_recv().expect("second").seq, first + 1);
    }

    #[test]
    fn source_failure_stops_the_pipeline_and_a_new_source_recovers_it() {
        let (radio, _) = Radio::new(Some(3));
        let live = LivePipeline::spawn(LiveSource::new(Box::new(radio), CENTER, RATE), true)
            .expect("spawn");
        let deadline = Instant::now() + WAIT;
        while live.status().running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = live.status();
        assert!(!status.running);
        assert_eq!(status.error_count, 1);
        assert!(matches!(
            live.latest_frame(None, WAIT),
            Err(LiveError::Source(_))
        ));
        let failed = live.open_source(
            Box::new(|| Err(HwError::Unavailable("refused".to_string()))),
            true,
            WAIT,
        );
        assert!(failed.is_err());
        live.open_source(Box::new(|| Ok(fm_source(1_000.0))), true, WAIT)
            .expect("open");
        live.latest_frame(None, WAIT).expect("frame");
        assert!(live.status().last_error.is_none());
    }

    #[test]
    fn a_reconnected_source_is_reconnected_again() {
        let (radio, _) = Radio::new(Some(3));
        let reopen: SourceReopener = Arc::new(|center, rate| {
            let (radio, _) = Radio::new(Some(3));
            Ok(LiveSource::new(Box::new(radio), center, rate))
        });
        let source = LiveSource::new(Box::new(radio), CENTER, RATE).reopenable(reopen);
        let live = LivePipeline::spawn(source, true).expect("spawn");
        let deadline = Instant::now() + 4 * WAIT;
        while live.status().recoveries < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = live.status();
        assert!(status.recoveries >= 2, "{}", status.recoveries);
        assert!(status.no_recovery.is_none());
    }

    #[test]
    fn recordings_match_their_reported_sample_counts() {
        let dir = TempDir::new("rec");
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.set_channel(Some(nfm(20_000.0, None)));
        let wav = dir.0.join("a.wav");
        live.start_audio_recording(&wav).expect("wav");
        assert!(live.start_audio_recording(&wav).is_err());
        live.start_iq_recording(&dir.0.join("iq")).expect("iq");
        assert!(live.set_sample_rate(512_000, WAIT).is_err());
        std::thread::sleep(Duration::from_millis(700));

        let audio = live.stop_audio_recording().expect("stop wav");
        assert!((20_000..40_000).contains(&audio.samples), "{audio:?}");
        assert_eq!(audio.dropped_blocks, 0);
        let bytes = std::fs::read(&wav).expect("wav bytes");
        assert_eq!(bytes.len() as u64, 44 + audio.samples * 2);
        let pcm: Vec<f32> = bytes[44..]
            .chunks_exact(2)
            .skip(9_600)
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
            .collect();
        assert!((dominant_hz(&pcm) - 1_000.0).abs() < 60.0);

        let iq = live.stop_iq_recording().expect("stop iq");
        let on_disk = std::fs::metadata(&iq.data_path).expect("data").len();
        assert!(iq.samples > 100_000, "{iq:?}");
        assert_eq!(on_disk, iq.samples * 8);
        let reopened = SigMfSource::open(iq.meta_path.expect("meta")).expect("reopen");
        assert_eq!(reopened.meta().global.sample_rate, Some(f64::from(RATE)));
        assert!(live.stop_iq_recording().is_err());
    }

    #[test]
    fn stopping_the_source_finalizes_recordings() {
        let dir = TempDir::new("stop");
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.set_channel(Some(nfm(20_000.0, None)));
        live.start_audio_recording(&dir.0.join("a.wav"))
            .expect("wav");
        std::thread::sleep(Duration::from_millis(300));
        live.stop(WAIT).expect("stop");
        live.start(WAIT).expect("start");
        assert!(live.stop_audio_recording().is_err());
        let last = live.disk_status().last_audio.expect("finished recording");
        assert_eq!(last.error.as_deref(), Some("source stopped"));
        assert_eq!(
            std::fs::metadata(&last.data_path).expect("file").len(),
            44 + last.samples * 2
        );
    }

    #[test]
    fn replay_dumps_real_history_and_restarts_after_retuning() {
        let dir = TempDir::new("replay");
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        assert!(live.dump_replay(&dir.0.join("none"), 1.0).is_err());
        assert!(live.configure_replay(Some(5)).is_err());
        live.configure_replay(Some(15)).expect("configure");
        std::thread::sleep(Duration::from_millis(900));
        let dump = live.dump_replay(&dir.0.join("r"), 0.5).expect("dump");
        assert_eq!(dump.samples_written, u64::from(RATE) / 2);
        assert_eq!(
            std::fs::metadata(&dump.data_path).expect("data").len(),
            dump.samples_written * 4
        );
        let mut back = SigMfSource::open(&dump.meta_path).expect("open dump");
        let block = back.read_block(4_096).expect("samples");
        assert!((cq_dsp::mean_power_dbfs(&block.samples) + 10.5).abs() < 1.0);

        live.tune(CENTER + 1_000_000, WAIT).expect("tune");
        std::thread::sleep(Duration::from_millis(200));
        let dump = live.dump_replay(&dir.0.join("r2"), 15.0).expect("dump");
        assert_eq!(dump.center_freq_hz, CENTER + 1_000_000);
        assert!(dump.samples_written < u64::from(RATE) / 2, "{dump:?}");
        live.configure_replay(None).expect("disable");
        assert!(live.dump_replay(&dir.0.join("r3"), 1.0).is_err());
    }

    #[test]
    fn recordings_and_dumps_are_dated_and_name_the_source() {
        let dir = TempDir::new("dated");
        let live = LivePipeline::spawn(fm_source(1_000.0), true).expect("spawn");
        live.configure_replay(Some(15)).expect("configure");
        std::thread::sleep(Duration::from_millis(1_500));
        let asked = now_unix_s();
        let dump = live.dump_replay(&dir.0.join("r"), 1.0).expect("dump");
        let info = live.start_iq_recording(&dir.0.join("iq")).expect("record");
        std::thread::sleep(Duration::from_millis(500));
        live.stop_iq_recording().expect("stop");

        let first = |path: &str| {
            let source = SigMfSource::open(path).expect("open");
            assert_eq!(
                source.meta().global.hw.as_deref(),
                Some("CQ Deterministic SimDevice")
            );
            let text = source.meta().captures[0]
                .datetime
                .clone()
                .expect("datetime");
            cq_hw::parse_utc(&text).expect("UTC")
        };
        // The dump starts one second before it was asked for, the recording when it was.
        let dumped = first(&dump.meta_path) - asked;
        assert!((-1.5..-0.7).contains(&dumped), "{dumped}");
        let meta = info.meta_path.expect("meta").display().to_string();
        let recorded = first(&meta) - asked;
        assert!((-0.3..0.5).contains(&recorded), "{recorded}");
    }
}
