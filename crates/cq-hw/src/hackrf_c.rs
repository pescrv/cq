//! Feature-gated Tier-1 static C driver boundary for `libhackrf`.
//!
//! Isolated strictly behind `#[cfg(feature = "hw-hackrf")]` and [`SdrBackend`] so
//! default / `--no-default-features` / `sim` builds require zero C toolchain or headers.
//! Real hardware verification requires linking against `libhackrf` and attaching a `HackRF` device.

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_void};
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
const DEFAULT_HACKRF_RATE_HZ: u32 = 8_000_000;
const DEFAULT_HACKRF_FREQ_HZ: u64 = 145_775_000;
const MAX_READ_WAIT: Duration = Duration::from_secs(5);

#[repr(C)]
struct HackrfDev {
    _private: [u8; 0],
}

#[repr(C)]
struct HackrfDeviceList {
    serial_numbers: *mut *mut c_char,
    usb_board_ids: *mut c_int,
    usb_device_index: *mut c_int,
    devicecount: c_int,
    usb_devices: *mut *mut c_void,
    usb_devicecount: c_int,
}

#[repr(C)]
struct HackrfTransfer {
    device: *mut HackrfDev,
    buffer: *mut u8,
    buffer_length: c_int,
    valid_length: c_int,
    rx_ctx: *mut c_void,
    tx_ctx: *mut c_void,
}

type HackrfSampleBlockCb = Option<unsafe extern "C" fn(*mut HackrfTransfer) -> c_int>;

extern "C" {
    fn hackrf_init() -> c_int;
    fn hackrf_exit() -> c_int;
    fn hackrf_device_list() -> *mut HackrfDeviceList;
    fn hackrf_device_list_free(list: *mut HackrfDeviceList);
    fn hackrf_open(device: *mut *mut HackrfDev) -> c_int;
    fn hackrf_open_by_serial(
        desired_serial_number: *const c_char,
        device: *mut *mut HackrfDev,
    ) -> c_int;
    fn hackrf_close(device: *mut HackrfDev) -> c_int;
    fn hackrf_set_freq(device: *mut HackrfDev, freq_hz: u64) -> c_int;
    fn hackrf_set_sample_rate(device: *mut HackrfDev, freq_hz: c_double) -> c_int;
    fn hackrf_set_baseband_filter_bandwidth(device: *mut HackrfDev, bandwidth_hz: u32) -> c_int;
    fn hackrf_set_lna_gain(device: *mut HackrfDev, value: u32) -> c_int;
    fn hackrf_set_vga_gain(device: *mut HackrfDev, value: u32) -> c_int;
    fn hackrf_set_amp_enable(device: *mut HackrfDev, value: u8) -> c_int;
    fn hackrf_set_antenna_enable(device: *mut HackrfDev, value: u8) -> c_int;
    fn hackrf_start_rx(
        device: *mut HackrfDev,
        callback: HackrfSampleBlockCb,
        rx_ctx: *mut c_void,
    ) -> c_int;
    fn hackrf_stop_rx(device: *mut HackrfDev) -> c_int;
}

/// Descriptor returned by [`enumerate_devices`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HackRfDescriptor {
    pub index: usize,
    pub serial: String,
    pub usb_board_id: i32,
}

struct HackRfRxQueue {
    samples: Mutex<VecDeque<Complex32>>,
    overflowed: AtomicBool,
}

impl HackRfRxQueue {
    fn new() -> Self {
        Self {
            samples: Mutex::new(VecDeque::with_capacity(65_536)),
            overflowed: AtomicBool::new(false),
        }
    }
}

unsafe extern "C" fn hackrf_rx_callback(transfer: *mut HackrfTransfer) -> c_int {
    if transfer.is_null() {
        return -1;
    }
    let tr = &*transfer;
    if tr.rx_ctx.is_null() || tr.buffer.is_null() || tr.valid_length <= 0 {
        return 0;
    }
    let queue = &*(tr.rx_ctx.cast::<HackRfRxQueue>());
    let byte_len = (tr.valid_length as usize / 2) * 2;
    let bytes = std::slice::from_raw_parts(tr.buffer, byte_len);

    if let Ok(mut guard) = queue.samples.lock() {
        for pair in bytes.chunks_exact(2) {
            if guard.len() >= MAX_CALLBACK_SAMPLES {
                queue.overflowed.store(true, Ordering::Relaxed);
                break;
            }
            let i = f32::from(pair[0] as i8) / 128.0;
            let q = f32::from(pair[1] as i8) / 128.0;
            guard.push_back(Complex32::new(i, q));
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

/// Enumerate attached `HackRF` devices via `libhackrf` without opening them.
pub fn enumerate_devices() -> Result<Vec<HackRfDescriptor>, HwError> {
    // SAFETY: `hackrf_init` / `hackrf_exit` are paired around enumeration.
    let rc = unsafe { hackrf_init() };
    check_rc("hackrf_init", rc)?;

    let mut out = Vec::new();
    // SAFETY: `hackrf_device_list` returns NULL or a list freed by `hackrf_device_list_free`.
    let list = unsafe { hackrf_device_list() };
    if !list.is_null() {
        let count = unsafe { (*list).devicecount.max(0) as usize };
        for idx in 0..count {
            let serial = unsafe {
                let s_ptr = *(*list).serial_numbers.add(idx);
                if s_ptr.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(s_ptr).to_string_lossy().into_owned()
                }
            };
            let usb_board_id = unsafe { *(*list).usb_board_ids.add(idx) };
            out.push(HackRfDescriptor {
                index: idx,
                serial,
                usb_board_id,
            });
        }
        unsafe {
            hackrf_device_list_free(list);
        }
    }
    unsafe {
        let _ = hackrf_exit();
    }
    Ok(out)
}

/// Safe Rust RX wrapper around an open `libhackrf` device handle.
pub struct HackRfDevice {
    dev: *mut HackrfDev,
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    streaming: bool,
    sample_cursor: u64,
    sequence: u64,
    rx_queue: Box<HackRfRxQueue>,
}

// SAFETY: `HackRfDevice` uniquely owns `dev` and `rx_queue`; `Drop` stops streaming
// before closing `dev` and releasing `rx_queue`.
unsafe impl Send for HackRfDevice {}

impl HackRfDevice {
    /// Open the first available `HackRF` device for RX streaming.
    pub fn open() -> Result<Self, HwError> {
        Self::open_impl(None)
    }

    /// Open a `HackRF` device matching the provided USB serial number.
    pub fn open_by_serial(serial: &str) -> Result<Self, HwError> {
        Self::open_impl(Some(serial))
    }

    fn open_impl(serial: Option<&str>) -> Result<Self, HwError> {
        let rc = unsafe { hackrf_init() };
        check_rc("hackrf_init", rc)?;

        let mut dev: *mut HackrfDev = ptr::null_mut();
        let open_rc = match serial {
            None => unsafe { hackrf_open(&raw mut dev) },
            Some(sn) => {
                let c_sn = CString::new(sn).map_err(|_| {
                    unsafe {
                        let _ = hackrf_exit();
                    }
                    HwError::Unavailable("HackRF serial contains NUL byte".to_string())
                })?;
                unsafe { hackrf_open_by_serial(c_sn.as_ptr(), &raw mut dev) }
            }
        };
        if open_rc != 0 || dev.is_null() {
            unsafe {
                let _ = hackrf_exit();
            }
            return Err(HwError::Unavailable(format!(
                "hackrf_open failed with code {open_rc}"
            )));
        }

        let id = serial.map_or_else(|| "hackrf:0".to_string(), |s| format!("hackrf:{s}"));
        let label =
            serial.map_or_else(|| "HackRF One".to_string(), |s| format!("HackRF One ({s})"));
        let info = DeviceInfo {
            id,
            label,
            driver: "hackrf-c".to_string(),
            min_freq_hz: 1_000_000,
            max_freq_hz: 6_000_000_000,
            max_sample_rate_hz: 20_000_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            dev,
            info,
            center_freq_hz: DEFAULT_HACKRF_FREQ_HZ,
            sample_rate_hz: DEFAULT_HACKRF_RATE_HZ,
            streaming: false,
            sample_cursor: 0,
            sequence: 0,
            rx_queue: Box::new(HackRfRxQueue::new()),
        })
    }

    /// Set the baseband filter bandwidth in Hz.
    pub fn set_baseband_filter_bandwidth(&mut self, bandwidth_hz: u32) -> Result<(), HwError> {
        let rc = unsafe { hackrf_set_baseband_filter_bandwidth(self.dev, bandwidth_hz) };
        check_rc("hackrf_set_baseband_filter_bandwidth", rc)
    }

    /// Set LNA gain (`0..=40` dB, rounded down to 8 dB steps).
    pub fn set_lna_gain(&mut self, db: u32) -> Result<(), HwError> {
        let clamped = (db.min(40) / 8) * 8;
        let rc = unsafe { hackrf_set_lna_gain(self.dev, clamped) };
        check_rc("hackrf_set_lna_gain", rc)
    }

    /// Set VGA gain (`0..=62` dB, rounded down to 2 dB steps).
    pub fn set_vga_gain(&mut self, db: u32) -> Result<(), HwError> {
        let clamped = (db.min(62) / 2) * 2;
        let rc = unsafe { hackrf_set_vga_gain(self.dev, clamped) };
        check_rc("hackrf_set_vga_gain", rc)
    }

    /// Enable or disable the RF front-end amplifier.
    pub fn set_amp_enable(&mut self, enabled: bool) -> Result<(), HwError> {
        let rc = unsafe { hackrf_set_amp_enable(self.dev, u8::from(enabled)) };
        check_rc("hackrf_set_amp_enable", rc)
    }

    /// Enable or disable antenna port DC bias power (3.3 V).
    pub fn set_antenna_enable(&mut self, enabled: bool) -> Result<(), HwError> {
        let rc = unsafe { hackrf_set_antenna_enable(self.dev, u8::from(enabled)) };
        check_rc("hackrf_set_antenna_enable", rc)
    }

    fn ensure_streaming(&mut self) -> Result<(), HwError> {
        if self.streaming {
            return Ok(());
        }
        let ctx = (&raw mut *self.rx_queue).cast::<c_void>();
        let rc = unsafe { hackrf_start_rx(self.dev, Some(hackrf_rx_callback), ctx) };
        check_rc("hackrf_start_rx", rc)?;
        self.streaming = true;
        Ok(())
    }
}

impl SdrBackend for HackRfDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        if center_freq_hz == 0 || center_freq_hz > self.info.max_freq_hz {
            return Err(HwError::DeviceError(format!(
                "HackRF frequency {center_freq_hz} Hz out of range (1..={} Hz)",
                self.info.max_freq_hz
            )));
        }
        let rc = unsafe { hackrf_set_freq(self.dev, center_freq_hz) };
        check_rc("hackrf_set_freq", rc)?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 || sample_rate_hz > self.info.max_sample_rate_hz {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let rc = unsafe { hackrf_set_sample_rate(self.dev, f64::from(sample_rate_hz)) };
        check_rc("hackrf_set_sample_rate", rc)?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        if let Some(db) = gain_db {
            if !db.is_finite() {
                return Err(HwError::DeviceError(format!(
                    "HackRF gain must be finite, got {db}"
                )));
            }
        }
        let total = gain_db.unwrap_or(24.0).clamp(0.0, 102.0).round() as u32;
        let lna = total.min(40);
        let vga = total.saturating_sub(lna).min(62);
        self.set_lna_gain(lna)?;
        self.set_vga_gain(vga)
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_READ_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "HackRF read_block size {num_samples} exceeds limit {MAX_READ_BLOCK_SAMPLES}"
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
                    HwError::DeviceError("HackRF RX queue mutex poisoned".to_string())
                })?;
            let take = (num_samples - samples.len()).min(guard.len());
            samples.extend(guard.drain(..take));
            drop(guard);
            if samples.len() < num_samples {
                if Instant::now() >= deadline {
                    return Err(HwError::Io("HackRF RX read timed out".to_string()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let discontinuity = self.rx_queue.overflowed.swap(false, Ordering::Relaxed);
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

impl Drop for HackRfDevice {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            if self.streaming {
                unsafe {
                    let _ = hackrf_stop_rx(self.dev);
                }
                self.streaming = false;
            }
            unsafe {
                let _ = hackrf_close(self.dev);
                let _ = hackrf_exit();
            }
            self.dev = ptr::null_mut();
        }
    }
}
