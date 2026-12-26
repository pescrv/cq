//! Feature-gated FFI boundary for `rtl-sdr-blog` (`librtlsdr`) + `libusb-1.0`.
//!
//! Isolated strictly behind `#[cfg(feature = "hw-rtlsdr-c")]` and [`SdrBackend`] so
//! default / `--no-default-features` / `sim` builds compile with zero C toolchain friction.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};

use crate::sigmf::cu8_to_complex;
use crate::{HwError, SdrBackend};

#[repr(C)]
struct RtlsdrDev {
    _private: [u8; 0],
}

/// Tuner IC reported by `rtlsdr_get_tuner_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RtlSdrTuner {
    Unknown,
    E4000,
    Fc0012,
    Fc0013,
    Fc2580,
    R820T,
    R828D,
    Other(c_int),
}

impl RtlSdrTuner {
    const fn from_raw(value: c_int) -> Self {
        match value {
            0 => Self::Unknown,
            1 => Self::E4000,
            2 => Self::Fc0012,
            3 => Self::Fc0013,
            4 => Self::Fc2580,
            5 => Self::R820T,
            6 => Self::R828D,
            other => Self::Other(other),
        }
    }
}

/// USB descriptor metadata returned by [`enumerate_devices`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtlSdrDescriptor {
    pub index: u32,
    pub name: String,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub likely_blog_v4: bool,
}

extern "C" {
    fn rtlsdr_get_device_count() -> u32;
    fn rtlsdr_get_device_name(index: u32) -> *const c_char;
    fn rtlsdr_get_device_usb_strings(
        index: u32,
        manufact: *mut c_char,
        product: *mut c_char,
        serial: *mut c_char,
    ) -> c_int;
    fn rtlsdr_get_index_by_serial(serial: *const c_char) -> c_int;
    fn rtlsdr_open(dev: *mut *mut RtlsdrDev, index: u32) -> c_int;
    fn rtlsdr_close(dev: *mut RtlsdrDev) -> c_int;
    fn rtlsdr_set_center_freq(dev: *mut RtlsdrDev, freq: u32) -> c_int;
    fn rtlsdr_get_center_freq(dev: *mut RtlsdrDev) -> u32;
    fn rtlsdr_set_freq_correction(dev: *mut RtlsdrDev, ppm: c_int) -> c_int;
    fn rtlsdr_get_tuner_type(dev: *mut RtlsdrDev) -> c_int;
    fn rtlsdr_get_tuner_gains(dev: *mut RtlsdrDev, gains: *mut c_int) -> c_int;
    fn rtlsdr_set_tuner_gain(dev: *mut RtlsdrDev, gain: c_int) -> c_int;
    fn rtlsdr_set_tuner_gain_mode(dev: *mut RtlsdrDev, manual: c_int) -> c_int;
    fn rtlsdr_set_tuner_bandwidth(dev: *mut RtlsdrDev, bw: u32) -> c_int;
    fn rtlsdr_set_sample_rate(dev: *mut RtlsdrDev, rate: u32) -> c_int;
    fn rtlsdr_get_sample_rate(dev: *mut RtlsdrDev) -> u32;
    fn rtlsdr_set_agc_mode(dev: *mut RtlsdrDev, on: c_int) -> c_int;
    fn rtlsdr_set_direct_sampling(dev: *mut RtlsdrDev, on: c_int) -> c_int;
    fn rtlsdr_set_offset_tuning(dev: *mut RtlsdrDev, on: c_int) -> c_int;
    fn rtlsdr_reset_buffer(dev: *mut RtlsdrDev) -> c_int;
    fn rtlsdr_read_sync(
        dev: *mut RtlsdrDev,
        buf: *mut c_void,
        len: c_int,
        n_read: *mut c_int,
    ) -> c_int;
    fn rtlsdr_set_bias_tee(dev: *mut RtlsdrDev, on: c_int) -> c_int;
}

fn c_buf_to_string(buf: &[u8; 256]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

/// Enumerate connected RTL-SDR dongles via `librtlsdr` without opening them.
pub fn enumerate_devices() -> Vec<RtlSdrDescriptor> {
    // SAFETY: `rtlsdr_get_device_count` takes no pointers and is safe to call anytime.
    let count = unsafe { rtlsdr_get_device_count() };
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `rtlsdr_get_device_name` returns either NULL or a static NUL-terminated string.
        let name = unsafe {
            let ptr = rtlsdr_get_device_name(idx);
            if ptr.is_null() {
                format!("RTL-SDR #{idx}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };

        let mut manufact = [0u8; 256];
        let mut product = [0u8; 256];
        let mut serial = [0u8; 256];
        // SAFETY: `rtl-sdr.h` guarantees each non-NULL buffer needs up to 256 bytes.
        let rc = unsafe {
            rtlsdr_get_device_usb_strings(
                idx,
                manufact.as_mut_ptr().cast::<c_char>(),
                product.as_mut_ptr().cast::<c_char>(),
                serial.as_mut_ptr().cast::<c_char>(),
            )
        };
        let (manufacturer, product, serial) = if rc == 0 {
            (
                c_buf_to_string(&manufact),
                c_buf_to_string(&product),
                c_buf_to_string(&serial),
            )
        } else {
            (String::new(), String::new(), String::new())
        };

        let likely_blog_v4 = product.to_ascii_lowercase().contains("blog v4")
            || (manufacturer.to_ascii_lowercase().contains("rtlsdrblog")
                && product.to_ascii_lowercase().contains("v4"));

        out.push(RtlSdrDescriptor {
            index: idx,
            name,
            manufacturer,
            product,
            serial,
            likely_blog_v4,
        });
    }
    out
}

/// Safe Rust wrapper around an open `rtl-sdr-blog` (`rtlsdr_dev_t`) handle.
pub struct RtlSdrDevice {
    dev: *mut RtlsdrDev,
    info: DeviceInfo,
    tuner: RtlSdrTuner,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    sample_cursor: u64,
    sequence: u64,
    raw_buf: Vec<u8>,
}

// SAFETY: `RtlSdrDevice` exclusively owns its `rtlsdr_dev_t` handle and closes it on Drop.
// No aliased references to the handle can escape the struct.
unsafe impl Send for RtlSdrDevice {}

impl RtlSdrDevice {
    /// Open an RTL-SDR device by zero-based index.
    pub fn open(index: u32) -> Result<Self, HwError> {
        let mut dev: *mut RtlsdrDev = ptr::null_mut();
        // SAFETY: `dev` is a valid stack pointer to receive the opened handle.
        let rc = unsafe { rtlsdr_open(&raw mut dev, index) };
        if rc != 0 || dev.is_null() {
            return Err(HwError::Unavailable(format!(
                "rtlsdr_open(index={index}) failed with code {rc}"
            )));
        }

        // SAFETY: `dev` is valid and uniquely owned by this function.
        let tuner = RtlSdrTuner::from_raw(unsafe { rtlsdr_get_tuner_type(dev) });
        // SAFETY: `dev` is valid and buffer reset is required before synchronous reads.
        let _ = unsafe { rtlsdr_reset_buffer(dev) };
        // SAFETY: `dev` is valid.
        let sample_rate_hz = unsafe { rtlsdr_get_sample_rate(dev) }.max(2_048_000);
        // SAFETY: `dev` is valid.
        let center_freq_hz = u64::from(unsafe { rtlsdr_get_center_freq(dev) });

        let min_freq_hz = if tuner == RtlSdrTuner::R828D {
            500_000
        } else {
            24_000_000
        };
        let info = DeviceInfo {
            id: format!("rtlsdr:{index}"),
            label: format!("RTL-SDR #{index} ({tuner:?})"),
            driver: "rtlsdr-c".to_string(),
            min_freq_hz,
            max_freq_hz: 1_766_000_000,
            max_sample_rate_hz: 3_200_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            dev,
            info,
            tuner,
            center_freq_hz,
            sample_rate_hz,
            sample_cursor: 0,
            sequence: 0,
            raw_buf: Vec::new(),
        })
    }

    /// Open an RTL-SDR device matching the given USB serial descriptor.
    pub fn open_by_serial(serial: &str) -> Result<Self, HwError> {
        let c_serial = CString::new(serial)
            .map_err(|_| HwError::Unavailable("RTL-SDR serial contains NUL byte".to_string()))?;
        // SAFETY: `c_serial` is a valid NUL-terminated C string.
        let idx = unsafe { rtlsdr_get_index_by_serial(c_serial.as_ptr()) };
        if idx < 0 {
            return Err(HwError::Unavailable(format!(
                "rtlsdr_get_index_by_serial('{serial}') failed with code {idx}"
            )));
        }
        Self::open(idx as u32)
    }

    /// Tuner IC detected on this dongle.
    pub fn tuner(&self) -> RtlSdrTuner {
        self.tuner
    }

    /// Query supported manual tuner gains in dB.
    pub fn supported_gains_db(&self) -> Vec<f32> {
        // SAFETY: Passing NULL queries the number of supported gain steps.
        let count = unsafe { rtlsdr_get_tuner_gains(self.dev, ptr::null_mut()) };
        if count <= 0 {
            return Vec::new();
        }
        let mut raw = vec![0 as c_int; count as usize];
        // SAFETY: `raw` is preallocated for `count` integers.
        let written = unsafe { rtlsdr_get_tuner_gains(self.dev, raw.as_mut_ptr()) };
        if written <= 0 {
            return Vec::new();
        }
        raw.truncate(written as usize);
        raw.into_iter().map(|g| (g as f32) / 10.0).collect()
    }

    /// Set crystal frequency correction in parts-per-million (ppm).
    pub fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_freq_correction(self.dev, ppm) };
        check_rc("rtlsdr_set_freq_correction", rc)
    }

    /// Enable or disable the GPIO0 bias tee (useful for Blog V3/V4 active antennas/LNAs).
    pub fn set_bias_tee(&mut self, enabled: bool) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_bias_tee(self.dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_bias_tee", rc)
    }

    /// Configure direct sampling mode (`0` = off, `1` = I-ADC, `2` = Q-ADC).
    pub fn set_direct_sampling(&mut self, mode: i32) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_direct_sampling(self.dev, mode) };
        check_rc("rtlsdr_set_direct_sampling", rc)
    }

    /// Enable or disable RTL2832 internal digital AGC.
    pub fn set_agc_mode(&mut self, enabled: bool) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_agc_mode(self.dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_agc_mode", rc)
    }

    /// Enable or disable offset tuning.
    pub fn set_offset_tuning(&mut self, enabled: bool) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_offset_tuning(self.dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_offset_tuning", rc)
    }

    /// Set tuner IF bandwidth in Hz (`0` = automatic selection).
    pub fn set_tuner_bandwidth(&mut self, bandwidth_hz: u32) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_tuner_bandwidth(self.dev, bandwidth_hz) };
        check_rc("rtlsdr_set_tuner_bandwidth", rc)
    }

    /// Reset USB transfer buffers before resuming streaming.
    pub fn reset_buffer(&mut self) -> Result<(), HwError> {
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_reset_buffer(self.dev) };
        check_rc("rtlsdr_reset_buffer", rc)
    }
}

fn check_rc(op: &str, rc: c_int) -> Result<(), HwError> {
    if rc == 0 {
        Ok(())
    } else {
        Err(HwError::DeviceError(format!("{op} failed with code {rc}")))
    }
}

impl SdrBackend for RtlSdrDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::DeviceError(format!(
                "RTL-SDR frequency {center_freq_hz} Hz exceeds u32 range"
            ))
        })?;
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_center_freq(self.dev, freq_u32) };
        check_rc("rtlsdr_set_center_freq", rc)?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        // SAFETY: `self.dev` is valid.
        let rc = unsafe { rtlsdr_set_sample_rate(self.dev, sample_rate_hz) };
        check_rc("rtlsdr_set_sample_rate", rc)?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        match gain_db {
            None => {
                // SAFETY: `self.dev` is valid.
                let rc = unsafe { rtlsdr_set_tuner_gain_mode(self.dev, 0) };
                check_rc("rtlsdr_set_tuner_gain_mode(auto)", rc)
            }
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::DeviceError(format!(
                        "RTL-SDR gain must be finite, got {db}"
                    )));
                }
                let scaled = (f64::from(db) * 10.0).round();
                if !scaled.is_finite()
                    || scaled < f64::from(c_int::MIN)
                    || scaled > f64::from(c_int::MAX)
                {
                    return Err(HwError::DeviceError(format!(
                        "RTL-SDR gain {db} dB out of c_int tenth-dB range"
                    )));
                }
                // SAFETY: `self.dev` is valid.
                let rc = unsafe { rtlsdr_set_tuner_gain_mode(self.dev, 1) };
                check_rc("rtlsdr_set_tuner_gain_mode(manual)", rc)?;
                let tenth_db = scaled as c_int;
                // SAFETY: `self.dev` is valid and manual mode is enabled.
                let rc = unsafe { rtlsdr_set_tuner_gain(self.dev, tenth_db) };
                check_rc("rtlsdr_set_tuner_gain", rc)
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        let needed_bytes = num_samples.checked_mul(2).ok_or_else(|| {
            HwError::DeviceError(format!("requested read size {num_samples} overflows"))
        })?;
        let len_c = c_int::try_from(needed_bytes).map_err(|_| {
            HwError::DeviceError(format!("requested read size {needed_bytes} exceeds c_int"))
        })?;
        self.raw_buf.resize(needed_bytes, 0);
        let mut n_read: c_int = 0;

        // SAFETY: `self.dev` is valid and `self.raw_buf` holds at least `needed_bytes` bytes.
        let rc = unsafe {
            rtlsdr_read_sync(
                self.dev,
                self.raw_buf.as_mut_ptr().cast::<c_void>(),
                len_c,
                &raw mut n_read,
            )
        };
        check_rc("rtlsdr_read_sync", rc)?;

        let byte_count = (n_read.max(0) as usize).min(needed_bytes);
        let aligned = (byte_count / 2) * 2;
        let mut samples = Vec::with_capacity(aligned / 2);
        for pair in self.raw_buf[..aligned].chunks_exact(2) {
            samples.push(cu8_to_complex(pair[0], pair[1]));
        }

        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz.max(1))) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(samples.len() as u64);
        let seq = self.sequence;
        self.sequence += 1;

        Ok(IqBlock::new(
            samples,
            self.center_freq_hz,
            self.sample_rate_hz,
            timestamp_ns,
            seq,
            false,
        ))
    }
}

impl Drop for RtlSdrDevice {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            // SAFETY: `self.dev` is uniquely owned and closed exactly once here.
            unsafe {
                let _ = rtlsdr_close(self.dev);
            }
            self.dev = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_does_not_crash_without_hardware() {
        let _devices = enumerate_devices();
    }
}
