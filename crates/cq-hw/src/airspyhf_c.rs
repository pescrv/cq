//! Feature-gated Tier-1 static C driver boundary for `libairspyhf` (Airspy HF+ / Discovery).
//!
//! Isolated strictly behind `#[cfg(feature = "hw-airspyhf")]` and [`SdrBackend`] so
//! default / `--no-default-features` / `sim` builds require zero C toolchain or headers.
//! Real hardware verification requires linking against `libairspyhf` and attaching an HF+ device.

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

const MAX_CALLBACK_SAMPLES: usize = 2 * 1024 * 1024;
const MAX_READ_BLOCK_SAMPLES: usize = 16 * 1024 * 1024;
const DEFAULT_AIRSPYHF_RATE_HZ: u32 = 768_000;
const DEFAULT_AIRSPYHF_FREQ_HZ: u64 = 7_074_000;
const MAX_READ_WAIT: Duration = Duration::from_secs(5);

#[repr(C)]
struct AirspyHfDev {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AirspyHfComplexFloat {
    re: f32,
    im: f32,
}

#[repr(C)]
struct AirspyHfTransfer {
    device: *mut AirspyHfDev,
    ctx: *mut c_void,
    samples: *mut AirspyHfComplexFloat,
    sample_count: c_int,
    dropped_samples: u64,
}

type AirspyHfSampleBlockCb = Option<unsafe extern "C" fn(*mut AirspyHfTransfer) -> c_int>;

extern "C" {
    fn airspyhf_list_devices(serials: *mut u64, count: c_int) -> c_int;
    fn airspyhf_open(device: *mut *mut AirspyHfDev) -> c_int;
    fn airspyhf_open_sn(device: *mut *mut AirspyHfDev, serial_number: u64) -> c_int;
    fn airspyhf_close(device: *mut AirspyHfDev) -> c_int;
    fn airspyhf_get_samplerates(device: *mut AirspyHfDev, buffer: *mut u32, len: u32) -> c_int;
    fn airspyhf_set_samplerate(device: *mut AirspyHfDev, samplerate: u32) -> c_int;
    fn airspyhf_set_freq(device: *mut AirspyHfDev, freq_hz: u32) -> c_int;
    fn airspyhf_set_hf_agc(device: *mut AirspyHfDev, flag: u8) -> c_int;
    fn airspyhf_set_hf_att(device: *mut AirspyHfDev, value: u8) -> c_int;
    fn airspyhf_set_hf_lna(device: *mut AirspyHfDev, flag: u8) -> c_int;
    fn airspyhf_start(
        device: *mut AirspyHfDev,
        callback: AirspyHfSampleBlockCb,
        ctx: *mut c_void,
    ) -> c_int;
    fn airspyhf_stop(device: *mut AirspyHfDev) -> c_int;
}

struct AirspyHfRxQueue {
    samples: Mutex<VecDeque<Complex32>>,
    discontinuity: AtomicBool,
}

impl AirspyHfRxQueue {
    fn new() -> Self {
        Self {
            samples: Mutex::new(VecDeque::with_capacity(65_536)),
            discontinuity: AtomicBool::new(false),
        }
    }
}

unsafe extern "C" fn airspyhf_rx_callback(transfer: *mut AirspyHfTransfer) -> c_int {
    if transfer.is_null() {
        return -1;
    }
    let tr = &*transfer;
    if tr.ctx.is_null() {
        return 0;
    }
    let queue = &*(tr.ctx.cast::<AirspyHfRxQueue>());
    if tr.dropped_samples > 0 {
        queue.discontinuity.store(true, Ordering::Relaxed);
    }
    if tr.samples.is_null() || tr.sample_count <= 0 {
        return 0;
    }
    let count = tr.sample_count as usize;
    let slice = std::slice::from_raw_parts(tr.samples, count);

    if let Ok(mut guard) = queue.samples.lock() {
        for s in slice {
            if guard.len() >= MAX_CALLBACK_SAMPLES {
                queue.discontinuity.store(true, Ordering::Relaxed);
                break;
            }
            guard.push_back(Complex32::new(s.re, s.im));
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

/// Enumerate attached Airspy HF+ serial numbers via `libairspyhf`.
pub fn enumerate_serials() -> Vec<u64> {
    let mut serials = vec![0u64; 16];
    let count = unsafe { airspyhf_list_devices(serials.as_mut_ptr(), serials.len() as c_int) };
    if count <= 0 {
        return Vec::new();
    }
    serials.truncate((count as usize).min(serials.len()));
    serials
}

/// Safe Rust wrapper around an open `libairspyhf` device handle.
pub struct AirspyHfDevice {
    dev: *mut AirspyHfDev,
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    streaming: bool,
    sample_cursor: u64,
    sequence: u64,
    rx_queue: Box<AirspyHfRxQueue>,
}

// SAFETY: `AirspyHfDevice` uniquely owns `dev` and `rx_queue`; `Drop` stops streaming
// before closing `dev` and releasing `rx_queue`.
unsafe impl Send for AirspyHfDevice {}

impl AirspyHfDevice {
    /// Open the first available Airspy HF+ / Discovery device.
    pub fn open() -> Result<Self, HwError> {
        Self::open_impl(None)
    }

    /// Open an Airspy HF+ / Discovery device by its 64-bit USB serial number.
    pub fn open_by_serial(serial: u64) -> Result<Self, HwError> {
        Self::open_impl(Some(serial))
    }

    fn open_impl(serial: Option<u64>) -> Result<Self, HwError> {
        let mut dev: *mut AirspyHfDev = ptr::null_mut();
        let rc = match serial {
            None => unsafe { airspyhf_open(&raw mut dev) },
            Some(sn) => unsafe { airspyhf_open_sn(&raw mut dev, sn) },
        };
        if rc != 0 || dev.is_null() {
            return Err(HwError::Unavailable(format!(
                "airspyhf_open failed with code {rc}"
            )));
        }

        let id = serial.map_or_else(
            || "airspyhf:0".to_string(),
            |s| format!("airspyhf:{s:016x}"),
        );
        let label = serial.map_or_else(
            || "Airspy HF+".to_string(),
            |s| format!("Airspy HF+ ({s:016x})"),
        );
        let info = DeviceInfo {
            id,
            label,
            driver: "airspyhf-c".to_string(),
            min_freq_hz: 9_000,
            max_freq_hz: 260_000_000,
            max_sample_rate_hz: 912_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            dev,
            info,
            center_freq_hz: DEFAULT_AIRSPYHF_FREQ_HZ,
            sample_rate_hz: DEFAULT_AIRSPYHF_RATE_HZ,
            streaming: false,
            sample_cursor: 0,
            sequence: 0,
            rx_queue: Box::new(AirspyHfRxQueue::new()),
        })
    }

    /// Query discrete sample rates reported by the connected Airspy HF+ device.
    pub fn supported_sample_rates(&self) -> Vec<u32> {
        let mut count: u32 = 0;
        if unsafe { airspyhf_get_samplerates(self.dev, &raw mut count, 0) } != 0 || count == 0 {
            return Vec::new();
        }
        let mut rates = vec![0u32; count as usize];
        if unsafe { airspyhf_get_samplerates(self.dev, rates.as_mut_ptr(), count) } != 0 {
            return Vec::new();
        }
        rates
    }

    /// Enable or disable HF AGC.
    pub fn set_hf_agc(&mut self, enabled: bool) -> Result<(), HwError> {
        let rc = unsafe { airspyhf_set_hf_agc(self.dev, u8::from(enabled)) };
        check_rc("airspyhf_set_hf_agc", rc)
    }

    /// Set HF step attenuator (`0..=8`, each step = 6 dB).
    pub fn set_hf_att(&mut self, step: u8) -> Result<(), HwError> {
        let rc = unsafe { airspyhf_set_hf_att(self.dev, step.min(8)) };
        check_rc("airspyhf_set_hf_att", rc)
    }

    /// Enable or disable the +6 dB HF LNA preamp.
    pub fn set_hf_lna(&mut self, enabled: bool) -> Result<(), HwError> {
        let rc = unsafe { airspyhf_set_hf_lna(self.dev, u8::from(enabled)) };
        check_rc("airspyhf_set_hf_lna", rc)
    }

    fn ensure_streaming(&mut self) -> Result<(), HwError> {
        if self.streaming {
            return Ok(());
        }
        let ctx = (&raw mut *self.rx_queue).cast::<c_void>();
        let rc = unsafe { airspyhf_start(self.dev, Some(airspyhf_rx_callback), ctx) };
        check_rc("airspyhf_start", rc)?;
        self.streaming = true;
        Ok(())
    }
}

impl SdrBackend for AirspyHfDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::DeviceError(format!(
                "Airspy HF+ frequency {center_freq_hz} Hz exceeds u32 range"
            ))
        })?;
        if freq_u32 == 0 || center_freq_hz > self.info.max_freq_hz {
            return Err(HwError::DeviceError(format!(
                "Airspy HF+ frequency {center_freq_hz} Hz out of range (1..={} Hz)",
                self.info.max_freq_hz
            )));
        }
        let rc = unsafe { airspyhf_set_freq(self.dev, freq_u32) };
        check_rc("airspyhf_set_freq", rc)?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 || sample_rate_hz > self.info.max_sample_rate_hz {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let rc = unsafe { airspyhf_set_samplerate(self.dev, sample_rate_hz) };
        check_rc("airspyhf_set_samplerate", rc)?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        match gain_db {
            None => self.set_hf_agc(true),
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::DeviceError(format!(
                        "Airspy HF+ gain must be finite, got {db}"
                    )));
                }
                self.set_hf_agc(false)?;
                // Map requested dB relative to 0 dB into HF step attenuator (0..=8 × 6 dB).
                let att_steps = ((-db.min(0.0)) / 6.0).round().clamp(0.0, 8.0) as u8;
                self.set_hf_att(att_steps)?;
                self.set_hf_lna(db >= 3.0)
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_READ_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "Airspy HF+ read_block size {num_samples} exceeds limit {MAX_READ_BLOCK_SAMPLES}"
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
            let mut guard = self.rx_queue.samples.lock().map_err(|_| {
                HwError::DeviceError("Airspy HF+ RX queue mutex poisoned".to_string())
            })?;
            let take = (num_samples - samples.len()).min(guard.len());
            samples.extend(guard.drain(..take));
            drop(guard);
            if samples.len() < num_samples {
                if Instant::now() >= deadline {
                    return Err(HwError::Io("Airspy HF+ RX read timed out".to_string()));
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

impl Drop for AirspyHfDevice {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            if self.streaming {
                unsafe {
                    let _ = airspyhf_stop(self.dev);
                }
                self.streaming = false;
            }
            unsafe {
                let _ = airspyhf_close(self.dev);
            }
            self.dev = ptr::null_mut();
        }
    }
}
