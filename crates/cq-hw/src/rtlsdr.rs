//! Native USB RTL-SDR in Rust (`rtlsdr-nusb`): no `librtlsdr` or `libusb` needed.
//!
//! The driver detaches the Linux DVB kernel driver itself. Linux still needs permission to open
//! the USB device (udev rules), and Windows a `WinUSB` driver on the dongle.

use std::time::Duration;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;
use rtlsdr_nusb::{Device, GainConfig, MaybeFuture, RxStream, TunerKind};

use crate::{rtlsdr_tuner_freq_bounds, HwError, SdrBackend};

/// Upper bound on samples requested in a single `read_block` call.
const MAX_BLOCK_SAMPLES: usize = 8 * 1024 * 1024;

/// How long a read may wait for samples before the receiver counts as gone.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Highest manual tuner gain the driver accepts, in dB.
const MAX_GAIN_DB: f32 = 52.5;

/// Settings applied when the dongle is opened.
#[derive(Debug, Clone, Copy)]
pub struct RtlSdrOptions {
    pub index: u32,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    /// Manual tuner gain in dB; `None` is automatic gain.
    pub gain_db: Option<f32>,
    pub ppm: i32,
    pub bias_tee: bool,
}

/// Number of RTL-SDR dongles on the USB bus, without opening any.
pub fn device_count() -> usize {
    Device::list().wait().map_or(0, |devices| devices.len())
}

fn gain_config(gain_db: Option<f32>) -> Result<GainConfig, HwError> {
    match gain_db {
        None => Ok(GainConfig::Auto),
        Some(db) if db.is_finite() => Ok(GainConfig::Manual(db.clamp(0.0, MAX_GAIN_DB))),
        Some(db) => Err(HwError::DeviceError(format!(
            "RTL-SDR gain must be finite, got {db}"
        ))),
    }
}

/// The step the user has to take for a given open failure, if it is a known one.
fn open_hint(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("no matching") {
        ": plug in the dongle and check that the system lists it"
    } else if cfg!(target_os = "windows") {
        ": install the WinUSB driver on the dongle with Zadig (interface 0)"
    } else if error.contains("permission") || error.contains("denied") {
        ": install packaging/linux/60-cq-sdr.rules in /lib/udev/rules.d/, run `sudo udevadm control --reload-rules`, and plug the dongle in again"
    } else if error.contains("busy") {
        ": another program is using the dongle, stop it first"
    } else {
        ""
    }
}

/// An open RTL-SDR dongle.
pub struct RtlSdrDevice {
    // Declared before `device` so that the stream is released first.
    stream: RxStream,
    device: Device,
    info: DeviceInfo,
    sample_cursor: u64,
    sequence: u64,
}

impl RtlSdrDevice {
    pub fn open(options: RtlSdrOptions) -> Result<Self, HwError> {
        let fail = |e: rtlsdr_nusb::Error| {
            let message = e.to_string();
            let hint = open_hint(&message);
            HwError::Unavailable(format!(
                "cannot open RTL-SDR #{}: {message}{hint}",
                options.index
            ))
        };
        let device = Device::builder()
            .index(options.index as usize)
            .frequency_hz(options.center_freq_hz)
            .sample_rate_hz(options.sample_rate_hz)
            .gain(gain_config(options.gain_db)?)
            .correction_ppm(options.ppm)
            .bias_tee(options.bias_tee)
            .open()
            .wait()
            .map_err(fail)?;
        let mut stream = device.rx_stream().map_err(fail)?;
        stream.start().wait().map_err(fail)?;

        let found = device.info();
        // Tuner codes of `rtlsdr_tuner_freq_bounds`. The Blog V4 and V4 Lite have an HF
        // upconverter.
        let upconverter = found.rtl_sdr_blog_v4 || found.rtl_sdr_blog_v4_lite;
        let tuner_code = if upconverter { 6 } else { 5 };
        let (min_freq_hz, max_freq_hz) = rtlsdr_tuner_freq_bounds(tuner_code);
        let tuner = match found.tuner {
            TunerKind::R820T => "R820T",
            TunerKind::R828D => "R828D",
            _ => "unknown tuner",
        };
        let info = DeviceInfo {
            id: format!("rtlsdr:{}", options.index),
            label: format!("RTL-SDR #{} ({tuner})", options.index),
            driver: "rtlsdr-nusb".to_string(),
            min_freq_hz,
            max_freq_hz,
            max_sample_rate_hz: 3_200_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };
        Ok(Self {
            stream,
            device,
            info,
            sample_cursor: 0,
            sequence: 0,
        })
    }

    /// Change a setting with the stream stopped, so that no sample from before it is delivered.
    fn restart_with(
        &mut self,
        what: &str,
        change: impl FnOnce(&mut Device) -> Result<(), rtlsdr_nusb::Error>,
    ) -> Result<(), HwError> {
        let error = |e: rtlsdr_nusb::Error| HwError::DeviceError(format!("RTL-SDR {what}: {e}"));
        self.stream.stop().wait().map_err(error)?;
        let changed = change(&mut self.device);
        // Restart even after a refused change: the previous settings still receive.
        let started = self.stream.start().wait();
        changed.map_err(error)?;
        started.map_err(error)
    }
}

impl SdrBackend for RtlSdrDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        self.restart_with("tune", |d| d.set_frequency_hz(center_freq_hz).wait())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        self.restart_with("sample rate", |d| {
            d.set_sample_rate_hz(sample_rate_hz).wait()
        })
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        let gain = gain_config(gain_db)?;
        self.restart_with("gain", |d| d.set_gain(gain).wait())
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "RTL-SDR read_block size {num_samples} exceeds limit {MAX_BLOCK_SAMPLES}"
            )));
        }
        let mut samples = vec![Complex32::default(); num_samples];
        let mut filled = 0;
        while filled < num_samples {
            let count = self
                .stream
                .read(&mut samples[filled..], Some(READ_TIMEOUT))
                .wait()
                .map_err(|e| HwError::DeviceError(format!("RTL-SDR read: {e}")))?;
            if count == 0 {
                return Err(HwError::DeviceError(format!(
                    "RTL-SDR sent no samples for {} s",
                    READ_TIMEOUT.as_secs()
                )));
            }
            filled += count;
        }

        let rate = self.device.actual_sample_rate_hz();
        let timestamp_ns =
            ((u128::from(self.sample_cursor) * 1_000_000_000u128) / u128::from(rate.max(1))) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(num_samples as u64);
        let seq = self.sequence;
        self.sequence = self.sequence.saturating_add(1);
        Ok(IqBlock::new(
            samples,
            self.device.config().frequency_hz(),
            self.device.config().sample_rate_hz(),
            timestamp_ns,
            seq,
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_missing_dongle_is_an_explicit_error() {
        let options = RtlSdrOptions {
            index: u32::MAX,
            center_freq_hz: 100_000_000,
            sample_rate_hz: 2_048_000,
            gain_db: None,
            ppm: 0,
            bias_tee: false,
        };
        let Err(HwError::Unavailable(message)) = RtlSdrDevice::open(options) else {
            panic!("index u32::MAX must not open");
        };
        assert!(message.contains("RTL-SDR"), "{message}");
    }

    #[test]
    fn gain_is_clamped_to_what_the_driver_accepts() {
        assert_eq!(gain_config(None).expect("auto"), GainConfig::Auto);
        assert_eq!(
            gain_config(Some(99.0)).expect("clamped"),
            GainConfig::Manual(MAX_GAIN_DB)
        );
        assert!(gain_config(Some(f32::NAN)).is_err());
    }
}
