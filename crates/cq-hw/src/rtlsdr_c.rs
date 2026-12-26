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
use crate::{
    nearest_supported_gain_tenth_db, rtlsdr_tuner_freq_bounds, validate_rtlsdr_sample_rate,
    HwError, SdrBackend, RTLSDR_DIRECT_SAMPLING_MAX_HZ,
};

/// Default sample rate programmed when `rtlsdr_get_sample_rate` returns `0`.
const DEFAULT_RTLSDR_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Upper bound on samples requested in a single `read_block` call.
const MAX_RTLSDR_BLOCK_SAMPLES: usize = 8 * 1024 * 1024;

/// USB bulk transfers must be a multiple of this many bytes.
const USB_PACKET_BYTES: usize = 512;

/// Bytes to request over USB so that `needed` bytes are available given `buffered` ones.
fn usb_read_len(needed: usize, buffered: usize) -> usize {
    needed
        .saturating_sub(buffered)
        .next_multiple_of(USB_PACKET_BYTES)
}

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
    fn as_u32(self) -> u32 {
        match self {
            Self::Unknown => 0,
            Self::E4000 => 1,
            Self::Fc0012 => 2,
            Self::Fc0013 => 3,
            Self::Fc2580 => 4,
            Self::R820T => 5,
            Self::R828D => 6,
            Self::Other(v) => v as u32,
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
    supported_gains_tenth_db: Vec<c_int>,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    direct_sampling: bool,
    sample_cursor: u64,
    sequence: u64,
    /// Bytes read from USB and not yet returned by `read_block`.
    raw_buf: Vec<u8>,
    /// Set once this handle powered the bias tee, so that `close` switches it off.
    bias_tee_on: bool,
}

// SAFETY: `RtlSdrDevice` exclusively owns its `rtlsdr_dev_t` handle and closes it on Drop.
// No aliased references to the handle can escape the struct.
unsafe impl Send for RtlSdrDevice {}

impl RtlSdrDevice {
    /// Open an RTL-SDR device by zero-based index.
    pub fn open(index: u32) -> Result<Self, HwError> {
        // SAFETY: `rtlsdr_get_device_count` takes no pointers.
        let count = unsafe { rtlsdr_get_device_count() };
        if count == 0 {
            return Err(HwError::Unavailable(
                "no RTL-SDR dongle found (librtlsdr reports 0 devices); plug one in and check that `lsusb` lists it"
                    .to_string(),
            ));
        }
        if index >= count {
            return Err(HwError::Unavailable(format!(
                "no RTL-SDR dongle at index {index} ({count} found, indices 0..={})",
                count - 1
            )));
        }
        let mut dev: *mut RtlsdrDev = ptr::null_mut();
        // SAFETY: `dev` is a valid stack pointer to receive the opened handle.
        let rc = unsafe { rtlsdr_open(&raw mut dev, index) };
        if rc != 0 || dev.is_null() {
            let hint = match rc {
                -3 => ": permission denied, install the rtl-sdr udev rules",
                -6 => ": device busy, stop other SDR programs or unload dvb_usb_rtl28xxu",
                _ => "",
            };
            return Err(HwError::Unavailable(format!(
                "rtlsdr_open(index={index}) failed with code {rc}{hint}"
            )));
        }

        // SAFETY: `dev` is valid and uniquely owned by this function.
        let tuner = RtlSdrTuner::from_raw(unsafe { rtlsdr_get_tuner_type(dev) });
        let supported_gains_tenth_db = query_tuner_gains_raw(dev);
        // SAFETY: `dev` is valid and buffer reset is required before synchronous reads.
        let _ = unsafe { rtlsdr_reset_buffer(dev) };
        // SAFETY: `dev` is valid.
        let raw_rate = unsafe { rtlsdr_get_sample_rate(dev) };
        let sample_rate_hz = if raw_rate == 0 {
            // SAFETY: `dev` is valid; ensure hardware and cached sample rate stay in sync.
            let set_rc = unsafe { rtlsdr_set_sample_rate(dev, DEFAULT_RTLSDR_SAMPLE_RATE_HZ) };
            if set_rc != 0 {
                // SAFETY: clean up handle before returning error.
                unsafe {
                    let _ = rtlsdr_close(dev);
                }
                return Err(HwError::DeviceError(format!(
                    "rtlsdr_set_sample_rate({DEFAULT_RTLSDR_SAMPLE_RATE_HZ}) failed with code {set_rc}"
                )));
            }
            DEFAULT_RTLSDR_SAMPLE_RATE_HZ
        } else {
            raw_rate
        };
        // SAFETY: `dev` is valid.
        let center_freq_hz = u64::from(unsafe { rtlsdr_get_center_freq(dev) });

        let (min_freq_hz, max_freq_hz) = rtlsdr_tuner_freq_bounds(tuner.as_u32());
        let info = DeviceInfo {
            id: format!("rtlsdr:{index}"),
            label: format!("RTL-SDR #{index} ({tuner:?})"),
            driver: "rtlsdr-c".to_string(),
            min_freq_hz,
            max_freq_hz,
            max_sample_rate_hz: 3_200_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            dev,
            info,
            tuner,
            supported_gains_tenth_db,
            center_freq_hz,
            sample_rate_hz,
            direct_sampling: false,
            sample_cursor: 0,
            sequence: 0,
            raw_buf: Vec::new(),
            bias_tee_on: false,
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
        if self.dev.is_null() {
            return Vec::new();
        }
        self.supported_gains_tenth_db
            .iter()
            .map(|&g| (g as f32) / 10.0)
            .collect()
    }

    /// Set crystal frequency correction in parts-per-million (ppm).
    pub fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_freq_correction(dev, ppm) };
        check_rc("rtlsdr_set_freq_correction", rc)
    }

    /// Enable or disable the GPIO0 bias tee (useful for Blog V3/V4 active antennas/LNAs).
    pub fn set_bias_tee(&mut self, enabled: bool) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_bias_tee(dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_bias_tee", rc)?;
        self.bias_tee_on = enabled;
        Ok(())
    }

    /// Configure direct sampling mode (`0` = off, `1` = I-ADC, `2` = Q-ADC).
    pub fn set_direct_sampling(&mut self, mode: i32) -> Result<(), HwError> {
        if !(0..=2).contains(&mode) {
            return Err(HwError::DeviceError(format!(
                "invalid RTL-SDR direct sampling mode {mode} (expected 0, 1, or 2)"
            )));
        }
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_direct_sampling(dev, mode) };
        check_rc("rtlsdr_set_direct_sampling", rc)?;
        self.direct_sampling = mode != 0;
        self.raw_buf.clear();
        Ok(())
    }

    /// Enable or disable RTL2832 internal digital AGC.
    pub fn set_agc_mode(&mut self, enabled: bool) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_agc_mode(dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_agc_mode", rc)
    }

    /// Enable or disable offset tuning.
    pub fn set_offset_tuning(&mut self, enabled: bool) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_offset_tuning(dev, i32::from(enabled)) };
        check_rc("rtlsdr_set_offset_tuning", rc)
    }

    /// Set tuner IF bandwidth in Hz (`0` = automatic selection).
    pub fn set_tuner_bandwidth(&mut self, bandwidth_hz: u32) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_tuner_bandwidth(dev, bandwidth_hz) };
        check_rc("rtlsdr_set_tuner_bandwidth", rc)
    }

    /// Reset USB transfer buffers before resuming streaming.
    pub fn reset_buffer(&mut self) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_reset_buffer(dev) };
        check_rc("rtlsdr_reset_buffer", rc)?;
        self.raw_buf.clear();
        Ok(())
    }

    /// Idempotently close the underlying `librtlsdr` device handle.
    ///
    /// Note: this wrapper uses synchronous `rtlsdr_read_sync` and spawns no background reader
    /// thread, so closing immediately releases the handle once.
    pub fn close(&mut self) {
        if self.bias_tee_on {
            // Do not leave antenna power on after this handle is gone.
            let _ = self.set_bias_tee(false);
        }
        if !self.dev.is_null() {
            // SAFETY: `self.dev` is uniquely owned and closed exactly once here.
            unsafe {
                let _ = rtlsdr_close(self.dev);
            }
            self.dev = ptr::null_mut();
        }
    }

    fn ensure_open(&self) -> Result<*mut RtlsdrDev, HwError> {
        if self.dev.is_null() {
            Err(HwError::Unavailable("RTL-SDR device is closed".to_string()))
        } else {
            Ok(self.dev)
        }
    }
}

fn query_tuner_gains_raw(dev: *mut RtlsdrDev) -> Vec<c_int> {
    // SAFETY: Passing NULL queries the number of supported gain steps.
    let count = unsafe { rtlsdr_get_tuner_gains(dev, ptr::null_mut()) };
    if count <= 0 {
        return Vec::new();
    }
    let mut raw = vec![0 as c_int; count as usize];
    // SAFETY: `raw` is preallocated for `count` integers.
    let written = unsafe { rtlsdr_get_tuner_gains(dev, raw.as_mut_ptr()) };
    if written <= 0 {
        return Vec::new();
    }
    raw.truncate((written as usize).min(raw.len()));
    raw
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
        let dev = self.ensure_open()?;
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::DeviceError(format!(
                "RTL-SDR frequency {center_freq_hz} Hz exceeds u32 range"
            ))
        })?;
        if self.direct_sampling {
            if center_freq_hz > RTLSDR_DIRECT_SAMPLING_MAX_HZ {
                return Err(HwError::DeviceError(format!(
                    "RTL-SDR direct-sampling frequency {center_freq_hz} Hz exceeds {RTLSDR_DIRECT_SAMPLING_MAX_HZ} Hz"
                )));
            }
        } else if center_freq_hz == 0 || center_freq_hz > self.info.max_freq_hz {
            return Err(HwError::DeviceError(format!(
                "RTL-SDR frequency {center_freq_hz} Hz out of range (1..={} Hz)",
                self.info.max_freq_hz
            )));
        }
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_center_freq(dev, freq_u32) };
        check_rc("rtlsdr_set_center_freq", rc)?;
        self.center_freq_hz = center_freq_hz;
        self.raw_buf.clear();
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        validate_rtlsdr_sample_rate(sample_rate_hz)?;
        // SAFETY: `dev` is valid.
        let rc = unsafe { rtlsdr_set_sample_rate(dev, sample_rate_hz) };
        check_rc("rtlsdr_set_sample_rate", rc)?;
        self.sample_rate_hz = sample_rate_hz;
        self.raw_buf.clear();
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        let dev = self.ensure_open()?;
        match gain_db {
            None => {
                // SAFETY: `dev` is valid.
                let rc = unsafe { rtlsdr_set_tuner_gain_mode(dev, 0) };
                check_rc("rtlsdr_set_tuner_gain_mode(auto)", rc)
            }
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::DeviceError(format!(
                        "RTL-SDR gain must be finite, got {db}"
                    )));
                }
                let tenth_db = if let Some(snapped) =
                    nearest_supported_gain_tenth_db(db, &self.supported_gains_tenth_db)
                {
                    snapped
                } else {
                    let scaled = (f64::from(db) * 10.0).round();
                    if !scaled.is_finite()
                        || scaled < f64::from(c_int::MIN)
                        || scaled > f64::from(c_int::MAX)
                    {
                        return Err(HwError::DeviceError(format!(
                            "RTL-SDR gain {db} dB out of c_int tenth-dB range"
                        )));
                    }
                    scaled as c_int
                };
                // SAFETY: `dev` is valid.
                let rc = unsafe { rtlsdr_set_tuner_gain_mode(dev, 1) };
                check_rc("rtlsdr_set_tuner_gain_mode(manual)", rc)?;
                // SAFETY: `dev` is valid and manual mode is enabled.
                let rc = unsafe { rtlsdr_set_tuner_gain(dev, tenth_db) };
                check_rc("rtlsdr_set_tuner_gain", rc)
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        let dev = self.ensure_open()?;
        if num_samples > MAX_RTLSDR_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "RTL-SDR read_block size {num_samples} exceeds limit {MAX_RTLSDR_BLOCK_SAMPLES}"
            )));
        }
        if num_samples == 0 {
            let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
                / u128::from(self.sample_rate_hz.max(1))) as u64;
            let seq = self.sequence;
            self.sequence = self.sequence.saturating_add(1);
            return Ok(IqBlock::new(
                Vec::new(),
                self.center_freq_hz,
                self.sample_rate_hz,
                timestamp_ns,
                seq,
                false,
            ));
        }
        // Cannot overflow: `num_samples` is bounded above.
        let needed_bytes = num_samples * 2;
        let buffered = self.raw_buf.len();
        if buffered < needed_bytes {
            let request = usb_read_len(needed_bytes, buffered);
            let len_c = c_int::try_from(request).map_err(|_| {
                HwError::DeviceError(format!("requested read size {request} exceeds c_int"))
            })?;
            self.raw_buf.resize(buffered + request, 0);
            let mut n_read: c_int = 0;
            // SAFETY: `dev` is valid and `self.raw_buf[buffered..]` holds `request` bytes.
            let rc = unsafe {
                rtlsdr_read_sync(
                    dev,
                    self.raw_buf[buffered..].as_mut_ptr().cast::<c_void>(),
                    len_c,
                    &raw mut n_read,
                )
            };
            let got = usize::try_from(n_read).map_or(0, |n| n.min(request));
            self.raw_buf
                .truncate(buffered + if rc == 0 { got } else { 0 });
            check_rc("rtlsdr_read_sync", rc)?;
        }

        let aligned = self.raw_buf.len().min(needed_bytes) / 2 * 2;
        let samples: Vec<_> = self.raw_buf[..aligned]
            .chunks_exact(2)
            .map(|pair| cu8_to_complex(pair[0], pair[1]))
            .collect();
        self.raw_buf.drain(..aligned);

        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz.max(1))) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(samples.len() as u64);
        let seq = self.sequence;
        self.sequence = self.sequence.saturating_add(1);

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
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_does_not_crash_without_hardware() {
        let _devices = enumerate_devices();
    }

    #[test]
    fn usb_reads_are_whole_packets_and_cover_the_request() {
        // A 64-point FFT needs 128 bytes; USB still has to be asked for a full packet.
        assert_eq!(usb_read_len(128, 0), 512);
        assert_eq!(usb_read_len(512, 0), 512);
        assert_eq!(usb_read_len(514, 0), 1024);
        assert_eq!(usb_read_len(1024, 384), 1024);
        assert_eq!(usb_read_len(896, 384), 512);
    }

    #[test]
    fn open_of_a_missing_dongle_is_an_explicit_error() {
        let Err(HwError::Unavailable(msg)) = RtlSdrDevice::open(u32::MAX) else {
            panic!("index u32::MAX must not open");
        };
        assert!(msg.contains("no RTL-SDR dongle"), "{msg}");
    }

    #[test]
    fn tuner_enum_roundtrips_and_open_by_serial_rejects_nul() {
        for (raw, expected) in [
            (0, RtlSdrTuner::Unknown),
            (1, RtlSdrTuner::E4000),
            (2, RtlSdrTuner::Fc0012),
            (3, RtlSdrTuner::Fc0013),
            (4, RtlSdrTuner::Fc2580),
            (5, RtlSdrTuner::R820T),
            (6, RtlSdrTuner::R828D),
            (99, RtlSdrTuner::Other(99)),
        ] {
            let tuner = RtlSdrTuner::from_raw(raw);
            assert_eq!(tuner, expected);
            assert_eq!(tuner.as_u32(), raw as u32);
        }
        assert!(matches!(
            RtlSdrDevice::open_by_serial("bad\0serial"),
            Err(HwError::Unavailable(_))
        ));
    }
}
