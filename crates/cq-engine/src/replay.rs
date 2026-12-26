//! `SigMF` v1.0.0 pre-trigger Instant Replay ring buffer (15–60 s configurable, bounded memory).

use std::path::Path;

use cq_dsp::IqBlock;
use cq_hw::{
    complex_to_ci16_le, complex_to_cu8, HwError, SigMfAnnotation, SigMfDataType, SigMfPathPair,
    SigMfSink,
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
}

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
    }

    /// Push a wideband [`IqBlock`] into the circular ring buffer (zero heap allocation).
    pub fn push_block(&mut self, block: &IqBlock) {
        self.last_center_freq_hz = block.center_freq_hz;
        self.push_samples(&block.samples);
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

        // Convert ring window back through SigMfSink in small stack-friendly chunks.
        let mut chunk = Vec::with_capacity(1024);
        for i in 0..count {
            let idx = (start + i) % cap;
            chunk.push(self.decode_at(idx));
            if chunk.len() == 1024 {
                sink.write_samples(&chunk)?;
                chunk.clear();
            }
        }
        if !chunk.is_empty() {
            sink.write_samples(&chunk)?;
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

    fn decode_at(&self, index: usize) -> Complex32 {
        let offset = index * self.bytes_per_sample;
        match self.config.datatype {
            SigMfDataType::Cf32Le => {
                let re = f32::from_le_bytes([
                    self.ring[offset],
                    self.ring[offset + 1],
                    self.ring[offset + 2],
                    self.ring[offset + 3],
                ]);
                let im = f32::from_le_bytes([
                    self.ring[offset + 4],
                    self.ring[offset + 5],
                    self.ring[offset + 6],
                    self.ring[offset + 7],
                ]);
                Complex32::new(re, im)
            }
            SigMfDataType::Cu8 => cq_hw::cu8_to_complex(self.ring[offset], self.ring[offset + 1]),
            SigMfDataType::Ci16Le => cq_hw::ci16_le_to_complex([
                self.ring[offset],
                self.ring[offset + 1],
                self.ring[offset + 2],
                self.ring[offset + 3],
            ]),
        }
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
}
