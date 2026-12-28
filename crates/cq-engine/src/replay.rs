//! `SigMF` v1.0.0 pre-trigger Instant Replay ring buffer (15–60 s configurable, bounded memory).

use std::collections::VecDeque;
use std::path::Path;

use cq_dsp::IqBlock;
use cq_hw::{
    complex_to_ci16_le, complex_to_cu8, format_utc, HwError, SigMfAnnotation, SigMfDataType,
    SigMfPathPair, SigMfSink,
};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Minimum configurable pre-trigger replay duration in seconds.
pub const MIN_REPLAY_DURATION_SECS: u32 = 15;
/// Maximum configurable pre-trigger replay duration in seconds.
pub const MAX_REPLAY_DURATION_SECS: u32 = 60;
/// Default hard memory ceiling (256 MiB) preventing unbounded RAM allocation.
pub const DEFAULT_MAX_REPLAY_BYTES: usize = 256 * 1024 * 1024;

/// Errors returned by [`InstantReplayBuffer`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReplayError {
    #[error("replay duration {0}s outside allowed range {MIN_REPLAY_DURATION_SECS}..={MAX_REPLAY_DURATION_SECS}s")]
    InvalidDurationSecs(u32),
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("replay buffer requires {required_bytes} bytes which exceeds cap {max_bytes} bytes")]
    MemoryCapExceeded {
        required_bytes: usize,
        max_bytes: usize,
    },
    #[error("no IQ samples available to dump")]
    EmptyBuffer,
    #[error("SigMF I/O error: {0}")]
    SigMf(String),
}

impl From<HwError> for ReplayError {
    fn from(err: HwError) -> Self {
        Self::SigMf(err.to_string())
    }
}

/// Configuration for [`InstantReplayBuffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstantReplayConfig {
    pub duration_secs: u32,
    pub sample_rate_hz: u32,
    pub center_freq_hz: u64,
    pub datatype: SigMfDataType,
    pub max_bytes: usize,
}

impl InstantReplayConfig {
    pub fn new(
        duration_secs: u32,
        sample_rate_hz: u32,
        center_freq_hz: u64,
        datatype: SigMfDataType,
    ) -> Self {
        Self {
            duration_secs,
            sample_rate_hz,
            center_freq_hz,
            datatype,
            max_bytes: DEFAULT_MAX_REPLAY_BYTES,
        }
    }
}

/// Summary returned after flushing a pre-trigger replay window to `SigMF` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayDumpSummary {
    pub meta_path: String,
    pub data_path: String,
    pub samples_written: u64,
    pub duration_ms: u64,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    pub datatype: SigMfDataType,
}

/// Bounded circular IQ ring buffer backed by compact `SigMF`-encoded sample bytes.
///
/// Stores the most recent `15..=60` seconds of IQ samples without allocating during steady-state
/// writes, and dumps any requested trailing window as a valid `SigMF` v1.0.0 `.sigmf-meta` +
/// `.sigmf-data` pair via [`cq_hw::SigMfSink`].
pub struct InstantReplayBuffer {
    config: InstantReplayConfig,
    capacity_samples: usize,
    bytes_per_sample: usize,
    ring: Vec<u8>,
    write_pos: usize,
    filled_samples: usize,
    total_samples_pushed: u64,
    last_center_freq_hz: u64,
    /// `(sample number since creation, UTC time of that sample)`, one per contiguous run.
    times: VecDeque<(u64, f64)>,
    hw: Option<String>,
}

/// Departure from the sample count that means time is not contiguous.
const TIME_JUMP_S: f64 = 0.002;

impl InstantReplayBuffer {
    /// Allocate a bounded pre-trigger replay ring buffer after validating duration and RAM cap.
    pub fn new(config: InstantReplayConfig) -> Result<Self, ReplayError> {
        if !(MIN_REPLAY_DURATION_SECS..=MAX_REPLAY_DURATION_SECS).contains(&config.duration_secs) {
            return Err(ReplayError::InvalidDurationSecs(config.duration_secs));
        }
        if config.sample_rate_hz == 0 {
            return Err(ReplayError::InvalidSampleRate(config.sample_rate_hz));
        }

        let bytes_per_sample = config.datatype.bytes_per_sample();
        let capacity_samples_u64 =
            u64::from(config.duration_secs).saturating_mul(u64::from(config.sample_rate_hz));
        let Ok(capacity_samples) = usize::try_from(capacity_samples_u64) else {
            return Err(ReplayError::MemoryCapExceeded {
                required_bytes: usize::MAX,
                max_bytes: config.max_bytes,
            });
        };
        let Some(required_bytes) = capacity_samples.checked_mul(bytes_per_sample) else {
            return Err(ReplayError::MemoryCapExceeded {
                required_bytes: usize::MAX,
                max_bytes: config.max_bytes,
            });
        };

        if required_bytes > config.max_bytes {
            return Err(ReplayError::MemoryCapExceeded {
                required_bytes,
                max_bytes: config.max_bytes,
            });
        }

        let last_center_freq_hz = config.center_freq_hz;
        Ok(Self {
            config,
            capacity_samples,
            bytes_per_sample,
            ring: vec![0u8; required_bytes],
            write_pos: 0,
            filled_samples: 0,
            total_samples_pushed: 0,
            last_center_freq_hz,
            times: VecDeque::new(),
            hw: None,
        })
    }

    pub fn capacity_samples(&self) -> usize {
        self.capacity_samples
    }

    pub fn capacity_bytes(&self) -> usize {
        self.ring.len()
    }

    pub fn buffered_samples(&self) -> usize {
        self.filled_samples
    }

    pub fn buffered_duration_secs(&self) -> f64 {
        self.filled_samples as f64 / f64::from(self.config.sample_rate_hz)
    }

    pub fn total_samples_pushed(&self) -> u64 {
        self.total_samples_pushed
    }

    pub fn clear(&mut self) {
        self.write_pos = 0;
        self.filled_samples = 0;
        self.times.clear();
    }

    /// Set the `core:hw` of dumps.
    pub fn set_hw(&mut self, hw: Option<String>) {
        self.hw = hw;
    }

    /// Push a wideband [`IqBlock`], whose first sample was taken at `unix_s` (if known), into
    /// the circular ring buffer. Allocates only when time jumps.
    pub fn push_block(&mut self, block: &IqBlock, unix_s: Option<f64>) {
        self.last_center_freq_hz = block.center_freq_hz;
        if let Some(t) = unix_s {
            let at = self.total_samples_pushed;
            if self
                .time_of(at)
                .is_none_or(|expected| (t - expected).abs() > TIME_JUMP_S)
            {
                self.times.push_back((at, t));
            }
        }
        self.push_samples(&block.samples);
        // Forget runs that have been overwritten entirely.
        let oldest = self.total_samples_pushed - self.filled_samples as u64;
        while self.times.get(1).is_some_and(|&(at, _)| at <= oldest) {
            self.times.pop_front();
        }
    }

    /// UTC time of sample number `sample`, from the run that contains it.
    fn time_of(&self, sample: u64) -> Option<f64> {
        let &(at, t) = self.times.iter().rev().find(|&&(at, _)| at <= sample)?;
        Some(t + (sample - at) as f64 / f64::from(self.config.sample_rate_hz))
    }

    /// Push raw complex IQ samples into the circular ring buffer (zero heap allocation).
    pub fn push_samples(&mut self, samples: &[Complex32]) {
        let bps = self.bytes_per_sample;
        let cap = self.capacity_samples;
        if cap == 0 {
            return;
        }
        for &s in samples {
            let offset = self.write_pos * bps;
            match self.config.datatype {
                SigMfDataType::Cf32Le => {
                    self.ring[offset..offset + 4].copy_from_slice(&s.re.to_le_bytes());
                    self.ring[offset + 4..offset + 8].copy_from_slice(&s.im.to_le_bytes());
                }
                SigMfDataType::Cu8 => {
                    let bytes = complex_to_cu8(s);
                    self.ring[offset..offset + 2].copy_from_slice(&bytes);
                }
                SigMfDataType::Ci16Le => {
                    let bytes = complex_to_ci16_le(s);
                    self.ring[offset..offset + 4].copy_from_slice(&bytes);
                }
            }
            self.write_pos = (self.write_pos + 1) % cap;
            if self.filled_samples < cap {
                self.filled_samples += 1;
            }
            self.total_samples_pushed = self.total_samples_pushed.saturating_add(1);
        }
    }

    /// Dump the most recent `seconds` (clamped to buffered length) to a `SigMF` v1.0.0 file pair.
    pub fn dump_last(
        &self,
        path: impl AsRef<Path>,
        seconds: f64,
        trigger_label: Option<&str>,
    ) -> Result<ReplayDumpSummary, ReplayError> {
        if self.filled_samples == 0 {
            return Err(ReplayError::EmptyBuffer);
        }

        let requested = if seconds.is_finite() && seconds > 0.0 {
            ((seconds * f64::from(self.config.sample_rate_hz)).round() as usize).max(1)
        } else {
            self.filled_samples
        };
        let count = requested.min(self.filled_samples);
        let cap = self.capacity_samples;
        let start = (self.write_pos + (cap - count)) % cap;

        let pair = SigMfPathPair::resolve(&path);
        let mut sink = SigMfSink::create(
            &path,
            self.config.datatype,
            self.config.sample_rate_hz,
            self.last_center_freq_hz,
        )?;
        sink.set_description(format!(
            "CQ Instant Replay pre-trigger dump ({}s window)",
            self.config.duration_secs
        ));
        sink.set_author("cq-engine");
        if let Some(hw) = &self.hw {
            sink.set_hw(hw.clone());
        }
        // The window starts in the past: date it by when its first sample was taken.
        let window_start = self.total_samples_pushed - count as u64;
        if let Some(t) = self.time_of(window_start) {
            sink.set_start_time(t);
        }

        if let Some(label) = trigger_label {
            sink.add_annotation(SigMfAnnotation {
                sample_start: 0,
                sample_count: Some(count as u64),
                freq_lower_edge: Some(
                    self.last_center_freq_hz as f64 - f64::from(self.config.sample_rate_hz) * 0.5,
                ),
                freq_upper_edge: Some(
                    self.last_center_freq_hz as f64 + f64::from(self.config.sample_rate_hz) * 0.5,
                ),
                label: Some(label.to_string()),
                comment: Some("pre-trigger instant replay capture".to_string()),
                extensions: std::collections::BTreeMap::new(),
            });
        }

        // The ring already holds the on-disk encoding, so the window is one or two raw slices.
        let bps = self.bytes_per_sample;
        let first = count.min(cap - start);
        let head = &self.ring[start * bps..(start + first) * bps];
        let tail = &self.ring[..(count - first) * bps];
        // Split the two slices wherever time jumps, to start a capture segment there.
        let mut written = 0;
        let jumps = self
            .times
            .iter()
            .filter(|&&(at, _)| at > window_start)
            .map(|&(at, t)| ((at - window_start) as usize, Some(t)))
            .chain([(count, None)]);
        for (end, time) in jumps {
            let (from, to) = (written * bps, end * bps);
            sink.write_encoded(&head[from.min(head.len())..to.min(head.len())])?;
            sink.write_encoded(
                &tail[from.saturating_sub(head.len())..to.saturating_sub(head.len())],
            )?;
            written = end;
            if let Some(t) = time {
                sink.record_capture(self.last_center_freq_hz, Some(format_utc(t)));
            }
        }
        sink.finish()?;

        let duration_ms =
            ((u128::from(count as u64) * 1000) / u128::from(self.config.sample_rate_hz)) as u64;

        Ok(ReplayDumpSummary {
            meta_path: pair.meta.display().to_string(),
            data_path: pair.data.display().to_string(),
            samples_written: count as u64,
            duration_ms,
            center_freq_hz: self.last_center_freq_hz,
            sample_rate_hz: self.config.sample_rate_hz,
            datatype: self.config.datatype,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use cq_hw::{SdrBackend, SigMfSource};

    use super::*;

    #[test]
    fn validates_duration_and_memory_cap() {
        assert_eq!(
            InstantReplayBuffer::new(InstantReplayConfig::new(
                10,
                48_000,
                145_775_000,
                SigMfDataType::Cf32Le
            ))
            .err(),
            Some(ReplayError::InvalidDurationSecs(10))
        );
        assert_eq!(
            InstantReplayBuffer::new(InstantReplayConfig::new(
                90,
                48_000,
                145_775_000,
                SigMfDataType::Cf32Le
            ))
            .err(),
            Some(ReplayError::InvalidDurationSecs(90))
        );

        let mut tiny_cap =
            InstantReplayConfig::new(60, 2_048_000, 145_775_000, SigMfDataType::Cf32Le);
        tiny_cap.max_bytes = 1024;
        assert!(matches!(
            InstantReplayBuffer::new(tiny_cap),
            Err(ReplayError::MemoryCapExceeded { .. })
        ));
    }

    #[test]
    fn wraps_ring_and_dumps_valid_sigmf_v1() {
        // 15 seconds at 100 Hz = 1500 samples capacity (tiny for fast unit test).
        let cfg = InstantReplayConfig::new(15, 100, 145_775_000, SigMfDataType::Cf32Le);
        let mut buf = InstantReplayBuffer::new(cfg).expect("replay buffer");
        assert_eq!(buf.capacity_samples(), 1500);

        let samples: Vec<Complex32> = (0..2000)
            .map(|i| Complex32::new(i as f32, -(i as f32)))
            .collect();
        buf.push_samples(&samples);
        assert_eq!(buf.buffered_samples(), 1500);
        assert_eq!(buf.total_samples_pushed(), 2000);

        let stem =
            std::env::temp_dir().join(format!("cq-engine-replay-test-{}", std::process::id()));
        let summary = buf
            .dump_last(&stem, 5.0, Some("burst-trigger"))
            .expect("dump last 5s");
        assert_eq!(summary.samples_written, 500);
        assert_eq!(summary.duration_ms, 5000);

        let mut src = SigMfSource::open(&stem).expect("reopen dumped SigMF");
        assert_eq!(src.meta().global.version, "1.0.0");
        assert_eq!(src.meta().annotations.len(), 1);
        assert_eq!(
            src.meta().annotations[0].label.as_deref(),
            Some("burst-trigger")
        );

        let block = src.read_block(500).expect("read back");
        assert_eq!(block.samples.len(), 500);
        // Should contain the trailing samples 1500..2000.
        assert!((block.samples[0].re - 1500.0).abs() < 1.0e-4);
        assert!((block.samples[499].re - 1999.0).abs() < 1.0e-4);

        let _ = fs::remove_file(&summary.meta_path);
        let _ = fs::remove_file(&summary.data_path);
    }

    #[test]
    fn guards_non_finite_dump_seconds_tiny_seconds_and_extreme_rate() {
        let huge = InstantReplayConfig::new(60, u32::MAX, 145_775_000, SigMfDataType::Cf32Le);
        // 60 * u32::MAX * 8 bytes is ~2 TiB, far above default cap; verify checked cap path.
        assert!(matches!(
            InstantReplayBuffer::new(huge),
            Err(ReplayError::MemoryCapExceeded { .. })
        ));

        let cfg = InstantReplayConfig::new(15, 100, 145_775_000, SigMfDataType::Cf32Le);
        let mut buf = InstantReplayBuffer::new(cfg).expect("buf");
        buf.push_samples(&[Complex32::new(0.25, -0.5); 20]);

        let stem =
            std::env::temp_dir().join(format!("cq-engine-replay-edge-{}", std::process::id()));
        for sec in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0] {
            let summary = buf.dump_last(&stem, sec, None).expect("fallback dump");
            assert_eq!(summary.samples_written, 20);
            let _ = fs::remove_file(&summary.meta_path);
            let _ = fs::remove_file(&summary.data_path);
        }

        // Tiny positive finite seconds rounds up to at least 1 sample.
        let tiny = buf.dump_last(&stem, 1.0e-9, None).expect("tiny dump");
        assert_eq!(tiny.samples_written, 1);
        let _ = fs::remove_file(&tiny.meta_path);
        let _ = fs::remove_file(&tiny.data_path);
    }

    #[test]
    fn dump_is_dated_when_its_first_sample_was_taken() {
        let cfg = InstantReplayConfig::new(15, 100, 145_775_000, SigMfDataType::Cu8);
        let mut buf = InstantReplayBuffer::new(cfg).expect("buffer");
        buf.set_hw(Some("test radio".to_string()));
        let block = IqBlock::new(
            vec![Complex32::new(0.0, 0.0); 500],
            145_775_000,
            100,
            0,
            0,
            false,
        );
        let t0 = 1_767_225_600.0; // 2026-01-01T00:00:00Z
                                  // 20 s of signal, 30 s of silence from the receiver, then 5 s more.
        for at in [0.0, 5.0, 10.0, 15.0, 50.0] {
            buf.push_block(&block, Some(t0 + at));
        }
        let stem = std::env::temp_dir().join(format!("cq-replay-time-{}", std::process::id()));
        let dump = |seconds| {
            buf.dump_last(&stem, seconds, None).expect("dump");
            let source = SigMfSource::open(&stem).expect("open");
            assert_eq!(source.meta().global.hw.as_deref(), Some("test radio"));
            source
                .meta()
                .captures
                .iter()
                .map(|c| (c.sample_start, c.datetime.clone().unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        // The ring holds 15 s: 10 s from before the gap and 5 s after it.
        assert_eq!(
            dump(15.0),
            [
                (0, "2026-01-01T00:00:10.000Z".to_string()),
                (1_000, "2026-01-01T00:00:50.000Z".to_string()),
            ]
        );
        assert_eq!(dump(7.0)[0].1, "2026-01-01T00:00:18.000Z");
        assert_eq!(dump(2.0), [(0, "2026-01-01T00:00:53.000Z".to_string())]);
        let pair = SigMfPathPair::resolve(&stem);
        let _ = fs::remove_file(pair.meta);
        let _ = fs::remove_file(pair.data);
    }
}
