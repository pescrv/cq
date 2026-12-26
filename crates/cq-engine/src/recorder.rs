//! Pure-Rust WAV recorder and trait/stub interface for OGG-Opus encoding (zero `ffmpeg`).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Audio recording container/codec format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    /// Uncompressed RIFF/WAVE 16-bit signed linear PCM.
    WavPcm16,
    /// Uncompressed RIFF/WAVE 32-bit IEEE floating point PCM.
    WavF32,
    /// OGG-Opus compressed stream (requires a linked [`OpusEncoder`] backend; zero `ffmpeg`).
    OggOpus,
}

/// Errors returned by [`WavWriter`] and [`AudioRecorder`].
#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("invalid channel count: {0} (expected 1 or 2)")]
    InvalidChannels(u16),
    #[error("recorder already finalized")]
    AlreadyFinalized,
    #[error("codec unavailable: {0}")]
    CodecUnavailable(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Pure-Rust RIFF/WAVE streaming writer supporting 16-bit PCM and 32-bit IEEE float.
pub struct WavWriter {
    writer: Option<BufWriter<File>>,
    sample_rate_hz: u32,
    channels: u16,
    format: AudioFormat,
    data_bytes_written: u32,
    frames_written: u64,
}

impl WavWriter {
    pub fn create(
        path: impl AsRef<Path>,
        sample_rate_hz: u32,
        channels: u16,
        format: AudioFormat,
    ) -> Result<Self, RecorderError> {
        if sample_rate_hz == 0 {
            return Err(RecorderError::InvalidSampleRate(sample_rate_hz));
        }
        if channels != 1 && channels != 2 {
            return Err(RecorderError::InvalidChannels(channels));
        }
        if format == AudioFormat::OggOpus {
            return Err(RecorderError::CodecUnavailable(
                "WavWriter only supports WavPcm16 and WavF32".to_string(),
            ));
        }
        let bytes_per_sample = match format {
            AudioFormat::WavPcm16 => 2_u32,
            AudioFormat::WavF32 => 4_u32,
            AudioFormat::OggOpus => unreachable!(),
        };
        let block_align = u32::from(channels) * bytes_per_sample;
        if sample_rate_hz.checked_mul(block_align).is_none() {
            return Err(RecorderError::InvalidSampleRate(sample_rate_hz));
        }

        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        write_wav_header(&mut writer, sample_rate_hz, channels, format, 0)?;

        Ok(Self {
            writer: Some(writer),
            sample_rate_hz,
            channels,
            format,
            data_bytes_written: 0,
            frames_written: 0,
        })
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    pub fn data_bytes_written(&self) -> u32 {
        self.data_bytes_written
    }

    /// Write interleaved normalized `f32` audio samples (`[-1.0, 1.0]`).
    pub fn write_samples(&mut self, samples: &[f32]) -> Result<(), RecorderError> {
        let writer = self
            .writer
            .as_mut()
            .ok_or(RecorderError::AlreadyFinalized)?;
        match self.format {
            AudioFormat::WavPcm16 => {
                for &s in samples {
                    let clamped = if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    let pcm = (clamped * 32_767.0).round() as i16;
                    writer.write_all(&pcm.to_le_bytes())?;
                    self.data_bytes_written = self.data_bytes_written.saturating_add(2);
                }
            }
            AudioFormat::WavF32 => {
                for &s in samples {
                    let clamped = if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    writer.write_all(&clamped.to_le_bytes())?;
                    self.data_bytes_written = self.data_bytes_written.saturating_add(4);
                }
            }
            AudioFormat::OggOpus => unreachable!("validated in create()"),
        }
        self.frames_written = self
            .frames_written
            .saturating_add((samples.len() / usize::from(self.channels)) as u64);
        Ok(())
    }

    /// Flush and patch the header sizes while recording continues, so that the file stays
    /// readable up to this point if the process is killed.
    pub fn checkpoint(&mut self) -> Result<(), RecorderError> {
        let (rate, channels, format, bytes) = (
            self.sample_rate_hz,
            self.channels,
            self.format,
            self.data_bytes_written,
        );
        let writer = self
            .writer
            .as_mut()
            .ok_or(RecorderError::AlreadyFinalized)?;
        writer.seek(SeekFrom::Start(0))?;
        write_wav_header(writer, rate, channels, format, bytes)?;
        writer.seek(SeekFrom::End(0))?;
        Ok(())
    }

    /// Patch RIFF and `data` chunk sizes and flush the file cleanly.
    pub fn finalize(mut self) -> Result<u64, RecorderError> {
        self.finalize_inner()?;
        Ok(self.frames_written)
    }

    fn finalize_inner(&mut self) -> Result<(), RecorderError> {
        let Some(mut writer) = self.writer.take() else {
            return Ok(());
        };
        writer.flush()?;
        writer.seek(SeekFrom::Start(0))?;
        write_wav_header(
            &mut writer,
            self.sample_rate_hz,
            self.channels,
            self.format,
            self.data_bytes_written,
        )?;
        writer.flush()?;
        Ok(())
    }
}

impl Drop for WavWriter {
    fn drop(&mut self) {
        let _ = self.finalize_inner();
    }
}

fn write_wav_header<W: Write>(
    w: &mut W,
    sample_rate_hz: u32,
    channels: u16,
    format: AudioFormat,
    data_bytes: u32,
) -> Result<(), RecorderError> {
    let (audio_format_tag, bits_per_sample): (u16, u16) = match format {
        AudioFormat::WavPcm16 => (1, 16), // WAVE_FORMAT_PCM
        AudioFormat::WavF32 => (3, 32),   // WAVE_FORMAT_IEEE_FLOAT
        AudioFormat::OggOpus => {
            return Err(RecorderError::CodecUnavailable(
                "not a WAV format".to_string(),
            ));
        }
    };
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate_hz.saturating_mul(u32::from(block_align));
    let riff_size = 36_u32.saturating_add(data_bytes);

    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16_u32.to_le_bytes())?; // PCM fmt chunk length
    w.write_all(&audio_format_tag.to_le_bytes())?;
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&sample_rate_hz.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&bits_per_sample.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

/// Trait implemented by an OGG-Opus encoder backend (e.g., future static `libopus` feature).
///
/// Keeps CQ free of `ffmpeg` subprocess dependencies.
pub trait OpusEncoder: Send {
    fn encode_samples(&mut self, samples: &[f32]) -> Result<(), RecorderError>;
    fn finish(self: Box<Self>) -> Result<u64, RecorderError>;
}

/// Clean default stub emitted when static `libopus` is not linked into the build.
#[derive(Debug, Default)]
pub struct OpusEncoderStub {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bitrate_bps: u32,
}

impl OpusEncoderStub {
    pub fn new(sample_rate_hz: u32, channels: u16, bitrate_bps: u32) -> Self {
        Self {
            sample_rate_hz,
            channels,
            bitrate_bps,
        }
    }
}

impl OpusEncoder for OpusEncoderStub {
    fn encode_samples(&mut self, _samples: &[f32]) -> Result<(), RecorderError> {
        Err(RecorderError::CodecUnavailable(
            "OGG-Opus encoder not linked (enable static libopus backend; ffmpeg is prohibited)"
                .to_string(),
        ))
    }

    fn finish(self: Box<Self>) -> Result<u64, RecorderError> {
        Err(RecorderError::CodecUnavailable(
            "OGG-Opus encoder not linked (enable static libopus backend; ffmpeg is prohibited)"
                .to_string(),
        ))
    }
}

/// Unified audio recorder facade over pure-Rust WAV and pluggable OGG-Opus encoders.
pub enum AudioRecorder {
    Wav(WavWriter),
    Opus(Box<dyn OpusEncoder>),
}

impl AudioRecorder {
    pub fn create_wav(
        path: impl AsRef<Path>,
        sample_rate_hz: u32,
        channels: u16,
        format: AudioFormat,
    ) -> Result<Self, RecorderError> {
        Ok(Self::Wav(WavWriter::create(
            path,
            sample_rate_hz,
            channels,
            format,
        )?))
    }

    pub fn from_opus_encoder(encoder: Box<dyn OpusEncoder>) -> Self {
        Self::Opus(encoder)
    }

    pub fn write_samples(&mut self, samples: &[f32]) -> Result<(), RecorderError> {
        match self {
            Self::Wav(w) => w.write_samples(samples),
            Self::Opus(enc) => enc.encode_samples(samples),
        }
    }

    pub fn finalize(self) -> Result<u64, RecorderError> {
        match self {
            Self::Wav(w) => w.finalize(),
            Self::Opus(enc) => enc.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn wav_pcm16_writes_valid_riff_header_and_payload() {
        let path =
            std::env::temp_dir().join(format!("cq-engine-wav-test-{}.wav", std::process::id()));
        let _ = fs::remove_file(&path);

        let mut rec =
            AudioRecorder::create_wav(&path, 48_000, 1, AudioFormat::WavPcm16).expect("create wav");
        let samples: Vec<f32> = (0..480).map(|i| (i as f32 / 480.0) * 0.5).collect();
        rec.write_samples(&samples).expect("write samples");
        let frames = rec.finalize().expect("finalize");
        assert_eq!(frames, 480);

        let bytes = fs::read(&path).expect("read wav");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        let data_len = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
        assert_eq!(data_len, 480 * 2);
        assert_eq!(bytes.len(), 44 + 480 * 2);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn wav_f32_writes_valid_float_header() {
        let path =
            std::env::temp_dir().join(format!("cq-engine-wavf32-test-{}.wav", std::process::id()));
        let _ = fs::remove_file(&path);

        let mut rec = AudioRecorder::create_wav(&path, 16_000, 2, AudioFormat::WavF32)
            .expect("create wav f32");
        rec.write_samples(&[0.0, 0.25, -0.25, 0.5])
            .expect("write stereo");
        let frames = rec.finalize().expect("finalize");
        assert_eq!(frames, 2);

        let bytes = fs::read(&path).expect("read wav");
        let tag = u16::from_le_bytes([bytes[20], bytes[21]]);
        assert_eq!(tag, 3); // IEEE float
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn opus_stub_returns_clean_unavailable_error() {
        let mut rec =
            AudioRecorder::from_opus_encoder(Box::new(OpusEncoderStub::new(48_000, 1, 24_000)));
        assert!(matches!(
            rec.write_samples(&[0.0; 16]),
            Err(RecorderError::CodecUnavailable(_))
        ));
        assert!(matches!(
            rec.finalize(),
            Err(RecorderError::CodecUnavailable(_))
        ));
    }

    #[test]
    fn wav_rejects_byte_rate_overflow_and_sanitizes_non_finite_samples() {
        let overflow_path = std::env::temp_dir().join(format!(
            "cq-engine-wav-overflow-test-{}.wav",
            std::process::id()
        ));
        assert!(matches!(
            WavWriter::create(&overflow_path, u32::MAX, 2, AudioFormat::WavF32),
            Err(RecorderError::InvalidSampleRate(u32::MAX))
        ));
        assert!(!overflow_path.exists());

        let path =
            std::env::temp_dir().join(format!("cq-engine-wav-nan-test-{}.wav", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut rec =
            AudioRecorder::create_wav(&path, 48_000, 1, AudioFormat::WavF32).expect("create");
        rec.write_samples(&[]).expect("empty write");
        rec.write_samples(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5])
            .expect("write non-finite");
        assert_eq!(rec.finalize().expect("finalize"), 4);

        let bytes = fs::read(&path).expect("read");
        for i in 0..3 {
            let off = 44 + i * 4;
            let val =
                f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            assert_eq!(val, 0.0);
        }
        let last = f32::from_le_bytes([bytes[56], bytes[57], bytes[58], bytes[59]]);
        assert_eq!(last, 0.5);
        let _ = fs::remove_file(&path);
    }
}
