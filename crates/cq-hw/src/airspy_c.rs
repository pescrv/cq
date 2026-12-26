//! Feature-gated Tier-1 static C driver boundary for `libairspy` (Airspy R2 / Mini).
//!
//! Isolated strictly behind `#[cfg(feature = "hw-airspy")]` and [`SdrBackend`] so
//! default / `--no-default-features` / `sim` builds require zero C toolchain or headers.
//! Real hardware verification requires linking against `libairspy` and attaching an Airspy device.

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::os::raw::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;

use crate::{HwError, SdrBackend};

const AIRSPY_SAMPLE_FLOAT32_IQ: c_int = 0;
const MAX_CALLBACK_SAMPLES: usize = 2 * 1024 * 1024;
const MAX_READ_BLOCK_SAMPLES: usize = 16 * 1024 * 1024;
const DEFAULT_AIRSPY_RATE_HZ: u32 = 2_500_000;
const DEFAULT_AIRSPY_FREQ_HZ: u64 = 145_775_000;
const MAX_READ_WAIT: Duration = Duration::from_secs(5);

#[repr(C)]
struct AirspyDev {
    _private: [u8; 0],
}

#[repr(C)]
struct AirspyTransfer {
    device: *mut AirspyDev,
    ctx: *mut c_void,
    samples: *mut c_void,
    sample_count: c_int,
    dropped_samples: u64,
    sample_type: c_int,
}

type AirspySampleBlockCb = Option<unsafe extern "C" fn(*mut AirspyTransfer) -> c_int>;

extern "C" {
    fn airspy_list_devices(serials: *mut u64, count: c_int) -> c_int;
    fn airspy_open(device: *mut *mut AirspyDev) -> c_int;
    fn airspy_open_sn(device: *mut *mut AirspyDev, serial_number: u64) -> c_int;
    fn airspy_close(device: *mut AirspyDev) -> c_int;
    fn airspy_get_samplerates(device: *mut AirspyDev, buffer: *mut u32, len: u32) -> c_int;
    fn airspy_set_samplerate(device: *mut AirspyDev, samplerate: u32) -> c_int;
    fn airspy_set_sample_type(device: *mut AirspyDev, sample_type: c_int) -> c_int;
    fn airspy_set_freq(device: *mut AirspyDev, freq_hz: u32) -> c_int;
    fn airspy_set_linearity_gain(device: *mut AirspyDev, value: u8) -> c_int;
    fn airspy_set_sensitivity_gain(device: *mut AirspyDev, value: u8) -> c_int;
    fn airspy_set_rf_bias(device: *mut AirspyDev, value: u8) -> c_int;
    fn airspy_start_rx(
        device: *mut AirspyDev,
        callback: AirspySampleBlockCb,
        rx_ctx: *mut c_void,
    ) -> c_int;
    fn airspy_stop_rx(device: *mut AirspyDev) -> c_int;
}

struct AirspyRxQueue {
    samples: Mutex<VecDeque<Complex32>>,
    discontinuity: AtomicBool,
}

impl AirspyRxQueue {
    fn new() -> Self {
        Self {
            samples: Mutex::new(VecDeque::with_capacity(65_536)),
            discontinuity: AtomicBool::new(false),
        }
    }
}

unsafe extern "C" fn airspy_rx_callback(transfer: *mut AirspyTransfer) -> c_int {
    if transfer.is_null() {
        return -1;
    }
    let tr = &*transfer;
    if tr.ctx.is_null() {
        return 0;
    }
    let queue = &*(tr.ctx.cast::<AirspyRxQueue>());
    if tr.dropped_samples > 0 {
        queue.discontinuity.store(true, Ordering::Relaxed);
    }
    if tr.samples.is_null() || tr.sample_count <= 0 {
        return 0;
    }
    let count = tr.sample_count as usize;
    let Some(float_len) = count.checked_mul(2) else {
        queue.discontinuity.store(true, Ordering::Relaxed);
        return 0;
    };
    let floats = std::slice::from_raw_parts(tr.samples.cast::<f32>(), float_len);

    if let Ok(mut guard) = queue.samples.lock() {
        for pair in floats.chunks_exact(2) {
            if guard.len() >= MAX_CALLBACK_SAMPLES {
                queue.discontinuity.store(true, Ordering::Relaxed);
                break;
            }
            guard.push_back(Complex32::new(pair[0], pair[1]));
        }
    }
    0
}

fn check_rc(op: &str, rc: c_int) -> Result<(), HwError> {
    if rc == 0 {
        Ok(())
    } else {
        Err(HwError::DeviceError(format!("{op} failed with code {rc}")))
    }
}

/// Enumerate attached Airspy R2 / Mini serial numbers via `libairspy`.
pub fn enumerate_serials() -> Vec<u64> {
    let mut serials = vec![0u64; 16];
    let count = unsafe { airspy_list_devices(serials.as_mut_ptr(), serials.len() as c_int) };
    if count <= 0 {
        return Vec::new();
    }
    serials.truncate((count as usize).min(serials.len()));
    serials
}

/// Safe Rust wrapper around an open `libairspy` device handle.
pub struct AirspyDevice {
    dev: *mut AirspyDev,
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    streaming: bool,
    sample_cursor: u64,
    sequence: u64,
    rx_queue: Box<AirspyRxQueue>,
}

// SAFETY: `AirspyDevice` uniquely owns `dev` and `rx_queue`; `Drop` stops streaming
// before closing `dev` and releasing `rx_queue`.
unsafe impl Send for AirspyDevice {}

impl AirspyDevice {
    /// Open the first available Airspy R2 / Mini device.
    pub fn open() -> Result<Self, HwError> {
        Self::open_impl(None)
    }

    /// Open an Airspy R2 / Mini device by its 64-bit USB serial number.
    pub fn open_by_serial(serial: u64) -> Result<Self, HwError> {
        Self::open_impl(Some(serial))
    }

    fn open_impl(serial: Option<u64>) -> Result<Self, HwError> {
        let mut dev: *mut AirspyDev = ptr::null_mut();
        let rc = match serial {
            None => unsafe { airspy_open(&raw mut dev) },
            Some(sn) => unsafe { airspy_open_sn(&raw mut dev, sn) },
        };
        if rc != 0 || dev.is_null() {
            return Err(HwError::Unavailable(format!(
                "airspy_open failed with code {rc}"
            )));
        }

        let rc = unsafe { airspy_set_sample_type(dev, AIRSPY_SAMPLE_FLOAT32_IQ) };
        if rc != 0 {
            unsafe {
                let _ = airspy_close(dev);
            }
            return Err(HwError::DeviceError(format!(
                "airspy_set_sample_type(FLOAT32_IQ) failed with code {rc}"
            )));
        }

        let id = serial.map_or_else(|| "airspy:0".to_string(), |s| format!("airspy:{s:016x}"));
        let label = serial.map_or_else(
            || "Airspy R2 / Mini".to_string(),
            |s| format!("Airspy R2 / Mini ({s:016x})"),
        );
        let info = DeviceInfo {
            id,
            label,
            driver: "airspy-c".to_string(),
            min_freq_hz: 24_000_000,
            max_freq_hz: 1_800_000_000,
            max_sample_rate_hz: 10_000_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            dev,
            info,
            center_freq_hz: DEFAULT_AIRSPY_FREQ_HZ,
            sample_rate_hz: DEFAULT_AIRSPY_RATE_HZ,
            streaming: false,
            sample_cursor: 0,
            sequence: 0,
            rx_queue: Box::new(AirspyRxQueue::new()),
        })
    }

    /// Query discrete sample rates reported by the connected Airspy device.
    pub fn supported_sample_rates(&self) -> Vec<u32> {
        let mut count: u32 = 0;
        if unsafe { airspy_get_samplerates(self.dev, &raw mut count, 0) } != 0 || count == 0 {
            return Vec::new();
        }
        let mut rates = vec![0u32; count as usize];
        if unsafe { airspy_get_samplerates(self.dev, rates.as_mut_ptr(), count) } != 0 {
            return Vec::new();
        }
        rates
    }

    /// Set Airspy linearity gain index (`0..=21`).
    pub fn set_linearity_gain(&mut self, index: u8) -> Result<(), HwError> {
        let rc = unsafe { airspy_set_linearity_gain(self.dev, index.min(21)) };
        check_rc("airspy_set_linearity_gain", rc)
    }

    /// Set Airspy sensitivity gain index (`0..=21`).
    pub fn set_sensitivity_gain(&mut self, index: u8) -> Result<(), HwError> {
        let rc = unsafe { airspy_set_sensitivity_gain(self.dev, index.min(21)) };
        check_rc("airspy_set_sensitivity_gain", rc)
    }

    /// Enable or disable the 4.5 V RF bias tee.
    pub fn set_rf_bias(&mut self, enabled: bool) -> Result<(), HwError> {
        let rc = unsafe { airspy_set_rf_bias(self.dev, u8::from(enabled)) };
        check_rc("airspy_set_rf_bias", rc)
    }

    fn ensure_streaming(&mut self) -> Result<(), HwError> {
        if self.streaming {
            return Ok(());
        }
        let ctx = (&raw mut *self.rx_queue).cast::<c_void>();
        let rc = unsafe { airspy_start_rx(self.dev, Some(airspy_rx_callback), ctx) };
        check_rc("airspy_start_rx", rc)?;
        self.streaming = true;
        Ok(())
    }
}

impl SdrBackend for AirspyDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::DeviceError(format!(
                "Airspy frequency {center_freq_hz} Hz exceeds u32 range"
            ))
        })?;
        if freq_u32 == 0 || center_freq_hz > self.info.max_freq_hz {
            return Err(HwError::DeviceError(format!(
                "Airspy frequency {center_freq_hz} Hz out of range (1..={} Hz)",
                self.info.max_freq_hz
            )));
        }
        let rc = unsafe { airspy_set_freq(self.dev, freq_u32) };
        check_rc("airspy_set_freq", rc)?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 || sample_rate_hz > self.info.max_sample_rate_hz {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let rc = unsafe { airspy_set_samplerate(self.dev, sample_rate_hz) };
        check_rc("airspy_set_samplerate", rc)?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        if let Some(db) = gain_db {
            if !db.is_finite() {
                return Err(HwError::DeviceError(format!(
                    "Airspy gain must be finite, got {db}"
                )));
            }
        }
        let idx = gain_db.unwrap_or(10.0).clamp(0.0, 21.0).round() as u8;
        self.set_linearity_gain(idx)
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_READ_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "Airspy read_block size {num_samples} exceeds limit {MAX_READ_BLOCK_SAMPLES}"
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
        self.ensure_streaming()?;
        let mut samples = Vec::with_capacity(num_samples);
        let deadline = Instant::now() + MAX_READ_WAIT;
        while samples.len() < num_samples {
            let mut guard =
                self.rx_queue.samples.lock().map_err(|_| {
                    HwError::DeviceError("Airspy RX queue mutex poisoned".to_string())
                })?;
            let take = (num_samples - samples.len()).min(guard.len());
            samples.extend(guard.drain(..take));
            drop(guard);
            if samples.len() < num_samples {
                if Instant::now() >= deadline {
                    return Err(HwError::Io("Airspy RX read timed out".to_string()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let discontinuity = self.rx_queue.discontinuity.swap(false, Ordering::Relaxed);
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
            discontinuity,
        ))
    }
}

impl Drop for AirspyDevice {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            if self.streaming {
                unsafe {
                    let _ = airspy_stop_rx(self.dev);
                }
                self.streaming = false;
            }
            unsafe {
                let _ = airspy_close(self.dev);
            }
            self.dev = ptr::null_mut();
        }
    }
}
