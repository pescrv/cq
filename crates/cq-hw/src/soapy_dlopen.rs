//! Feature-gated runtime `dlopen` loader scaffold for `libSoapySDR` C API (`BSL-1.0`).
//!
//! Strictly avoids static linking against proprietary vendor SDR SDKs (e.g., `SDRplay`)
//! per `docs/OSS_STRATEGY.md`: all Tier-2 devices enter exclusively through a user-installed
//! `libSoapySDR` shared library loaded at runtime.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_longlong, c_void};
use std::ptr;
use std::sync::Arc;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;

use crate::{HwError, SdrBackend};

/// `SOAPY_SDR_RX` direction constant from `SoapySDR/Constants.h`.
pub const SOAPY_SDR_RX: c_int = 1;

/// `SOAPY_SDR_CF32` stream format string from `SoapySDR/Formats.h`.
pub const SOAPY_SDR_CF32: &str = "CF32";

/// Upper bound on samples requested in a single `read_block` call.
const MAX_SOAPY_BLOCK_SAMPLES: usize = 16 * 1024 * 1024;

/// Candidate shared library names probed by [`SoapyLibrary::load_default`].
#[cfg(target_os = "linux")]
pub const SOAPY_LIBRARY_CANDIDATES: &[&str] =
    &["libSoapySDR.so.0.8", "libSoapySDR.so.0.7", "libSoapySDR.so"];

#[cfg(target_os = "macos")]
pub const SOAPY_LIBRARY_CANDIDATES: &[&str] = &[
    "libSoapySDR.0.8.dylib",
    "libSoapySDR.0.7.dylib",
    "libSoapySDR.dylib",
];

#[cfg(target_os = "windows")]
pub const SOAPY_LIBRARY_CANDIDATES: &[&str] = &["SoapySDR.dll"];

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub const SOAPY_LIBRARY_CANDIDATES: &[&str] = &["libSoapySDR.so"];

#[repr(C)]
struct SoapyKwargs {
    size: usize,
    keys: *mut *mut c_char,
    vals: *mut *mut c_char,
}

#[repr(C)]
struct SoapyDeviceRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct SoapyStreamRaw {
    _private: [u8; 0],
}

type FnGetStr = unsafe extern "C" fn() -> *const c_char;
type FnEnumerateStrArgs = unsafe extern "C" fn(*const c_char, *mut usize) -> *mut SoapyKwargs;
type FnKwargsListClear = unsafe extern "C" fn(*mut SoapyKwargs, usize);
type FnMakeStrArgs = unsafe extern "C" fn(*const c_char) -> *mut SoapyDeviceRaw;
type FnUnmake = unsafe extern "C" fn(*mut SoapyDeviceRaw) -> c_int;
type FnSetFrequency =
    unsafe extern "C" fn(*mut SoapyDeviceRaw, c_int, usize, c_double, *const SoapyKwargs) -> c_int;
type FnSetSampleRate = unsafe extern "C" fn(*mut SoapyDeviceRaw, c_int, usize, c_double) -> c_int;
type FnSetGain = unsafe extern "C" fn(*mut SoapyDeviceRaw, c_int, usize, c_double) -> c_int;
type FnSetGainMode = unsafe extern "C" fn(*mut SoapyDeviceRaw, c_int, usize, bool) -> c_int;
type FnSetupStream = unsafe extern "C" fn(
    *mut SoapyDeviceRaw,
    c_int,
    *const c_char,
    *const usize,
    usize,
    *const SoapyKwargs,
) -> *mut SoapyStreamRaw;
type FnActivateStream = unsafe extern "C" fn(
    *mut SoapyDeviceRaw,
    *mut SoapyStreamRaw,
    c_int,
    c_longlong,
    usize,
) -> c_int;
type FnDeactivateStream =
    unsafe extern "C" fn(*mut SoapyDeviceRaw, *mut SoapyStreamRaw, c_int, c_longlong) -> c_int;
type FnCloseStream = unsafe extern "C" fn(*mut SoapyDeviceRaw, *mut SoapyStreamRaw) -> c_int;
type FnReadStream = unsafe extern "C" fn(
    *mut SoapyDeviceRaw,
    *mut SoapyStreamRaw,
    *const *mut c_void,
    usize,
    *mut c_int,
    *mut c_longlong,
    c_longlong,
) -> c_int;

#[cfg(unix)]
mod dynlib {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_void};

    const RTLD_NOW: c_int = 2;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub struct Handle(*mut c_void);

    // SAFETY: Library handle pointers from `dlopen` are process-global and thread-safe to retain.
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}

    impl Handle {
        pub fn open(name: &str) -> Result<Self, String> {
            let c_name = CString::new(name).map_err(|_| "library name contains NUL".to_string())?;
            // SAFETY: `c_name` is a valid NUL-terminated string.
            let ptr = unsafe { dlopen(c_name.as_ptr(), RTLD_NOW) };
            if ptr.is_null() {
                // SAFETY: `dlerror` returns NULL or a NUL-terminated diagnostic message.
                let msg = unsafe {
                    let err = dlerror();
                    if err.is_null() {
                        "unknown dlopen error".to_string()
                    } else {
                        CStr::from_ptr(err).to_string_lossy().into_owned()
                    }
                };
                return Err(msg);
            }
            Ok(Self(ptr))
        }

        pub fn symbol(&self, name: &str) -> Result<*mut c_void, String> {
            let c_name = CString::new(name).map_err(|_| "symbol name contains NUL".to_string())?;
            // SAFETY: `self.0` is an open library handle and `c_name` is NUL-terminated.
            let sym = unsafe { dlsym(self.0, c_name.as_ptr()) };
            if sym.is_null() {
                return Err(format!("missing SoapySDR symbol '{name}'"));
            }
            Ok(sym)
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `dlopen` and is closed once on Drop.
                unsafe {
                    let _ = dlclose(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(windows)]
mod dynlib {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_void};

    extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(h_module: *mut c_void) -> i32;
    }

    pub struct Handle(*mut c_void);

    // SAFETY: HMODULE handles are process-global and thread-safe to retain.
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}

    impl Handle {
        pub fn open(name: &str) -> Result<Self, String> {
            let c_name = CString::new(name).map_err(|_| "library name contains NUL".to_string())?;
            // SAFETY: `c_name` is a valid NUL-terminated string.
            let ptr = unsafe { LoadLibraryA(c_name.as_ptr()) };
            if ptr.is_null() {
                return Err(format!("LoadLibraryA('{name}') returned NULL"));
            }
            Ok(Self(ptr))
        }

        pub fn symbol(&self, name: &str) -> Result<*mut c_void, String> {
            let c_name = CString::new(name).map_err(|_| "symbol name contains NUL".to_string())?;
            // SAFETY: `self.0` is an open HMODULE and `c_name` is NUL-terminated.
            let sym = unsafe { GetProcAddress(self.0, c_name.as_ptr()) };
            if sym.is_null() {
                return Err(format!("missing SoapySDR symbol '{name}'"));
            }
            Ok(sym)
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `LoadLibraryA` and is freed once on Drop.
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

struct SoapyApi {
    get_abi_version: FnGetStr,
    get_lib_version: FnGetStr,
    enumerate_str_args: FnEnumerateStrArgs,
    kwargs_list_clear: FnKwargsListClear,
    make_str_args: FnMakeStrArgs,
    unmake: FnUnmake,
    set_frequency: FnSetFrequency,
    set_sample_rate: FnSetSampleRate,
    set_gain: FnSetGain,
    set_gain_mode: FnSetGainMode,
    setup_stream: FnSetupStream,
    activate_stream: FnActivateStream,
    deactivate_stream: FnDeactivateStream,
    close_stream: FnCloseStream,
    read_stream: FnReadStream,
}

macro_rules! load_fn {
    ($handle:expr, $sym:literal, $ty:ty) => {{
        let raw = $handle.symbol($sym).map_err(HwError::Unavailable)?;
        // SAFETY: Caller relies on the documented SoapySDR C ABI symbol signature.
        unsafe { std::mem::transmute::<*mut c_void, $ty>(raw) }
    }};
}

/// Loaded runtime handle to `libSoapySDR` C API.
pub struct SoapyLibrary {
    _handle: dynlib::Handle,
    api: SoapyApi,
    loaded_name: String,
}

impl SoapyLibrary {
    /// Probe the platform's standard `libSoapySDR` shared library names and load the first match.
    pub fn load_default() -> Result<Arc<Self>, HwError> {
        let mut last_err = String::new();
        for candidate in SOAPY_LIBRARY_CANDIDATES {
            match Self::load_from_name(candidate) {
                Ok(lib) => return Ok(lib),
                Err(HwError::Unavailable(msg)) => last_err = msg,
                Err(err) => return Err(err),
            }
        }
        Err(HwError::Unavailable(format!(
            "libSoapySDR not found at runtime (tried {SOAPY_LIBRARY_CANDIDATES:?}): {last_err}"
        )))
    }

    /// Load `libSoapySDR` from an explicit shared library path or soname.
    pub fn load_from_name(name: &str) -> Result<Arc<Self>, HwError> {
        let handle = dynlib::Handle::open(name).map_err(HwError::Unavailable)?;
        let api = SoapyApi {
            get_abi_version: load_fn!(handle, "SoapySDR_getABIVersion", FnGetStr),
            get_lib_version: load_fn!(handle, "SoapySDR_getLibVersion", FnGetStr),
            enumerate_str_args: load_fn!(
                handle,
                "SoapySDRDevice_enumerateStrArgs",
                FnEnumerateStrArgs
            ),
            kwargs_list_clear: load_fn!(handle, "SoapySDRKwargsList_clear", FnKwargsListClear),
            make_str_args: load_fn!(handle, "SoapySDRDevice_makeStrArgs", FnMakeStrArgs),
            unmake: load_fn!(handle, "SoapySDRDevice_unmake", FnUnmake),
            set_frequency: load_fn!(handle, "SoapySDRDevice_setFrequency", FnSetFrequency),
            set_sample_rate: load_fn!(handle, "SoapySDRDevice_setSampleRate", FnSetSampleRate),
            set_gain: load_fn!(handle, "SoapySDRDevice_setGain", FnSetGain),
            set_gain_mode: load_fn!(handle, "SoapySDRDevice_setGainMode", FnSetGainMode),
            setup_stream: load_fn!(handle, "SoapySDRDevice_setupStream", FnSetupStream),
            activate_stream: load_fn!(handle, "SoapySDRDevice_activateStream", FnActivateStream),
            deactivate_stream: load_fn!(
                handle,
                "SoapySDRDevice_deactivateStream",
                FnDeactivateStream
            ),
            close_stream: load_fn!(handle, "SoapySDRDevice_closeStream", FnCloseStream),
            read_stream: load_fn!(handle, "SoapySDRDevice_readStream", FnReadStream),
        };
        Ok(Arc::new(Self {
            _handle: handle,
            api,
            loaded_name: name.to_string(),
        }))
    }

    /// Name or path of the loaded shared library.
    pub fn loaded_name(&self) -> &str {
        &self.loaded_name
    }

    /// ABI version reported by `SoapySDR_getABIVersion()`.
    pub fn abi_version(&self) -> String {
        // SAFETY: `SoapySDR_getABIVersion` returns a static NUL-terminated string.
        unsafe {
            let ptr = (self.api.get_abi_version)();
            if ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    /// Library version reported by `SoapySDR_getLibVersion()`.
    pub fn lib_version(&self) -> String {
        // SAFETY: `SoapySDR_getLibVersion` returns a static NUL-terminated string.
        unsafe {
            let ptr = (self.api.get_lib_version)();
            if ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    /// Enumerate device argument strings visible through the loaded `libSoapySDR`.
    pub fn enumerate_device_args(&self, filter: &str) -> Result<Vec<String>, HwError> {
        let c_filter = CString::new(filter)
            .map_err(|_| HwError::DeviceError("SoapySDR filter contains NUL byte".to_string()))?;
        let mut count: usize = 0;
        // SAFETY: `c_filter` is NUL-terminated and `count` is a valid out-pointer.
        let list = unsafe { (self.api.enumerate_str_args)(c_filter.as_ptr(), &raw mut count) };
        if list.is_null() || count == 0 {
            return Ok(Vec::new());
        }

        let mut results = Vec::with_capacity(count);
        // SAFETY: `list` points to `count` `SoapyKwargs` structs owned until `kwargs_list_clear`.
        unsafe {
            let slice = std::slice::from_raw_parts(list, count);
            for kwargs in slice {
                let mut pairs = Vec::with_capacity(kwargs.size);
                for idx in 0..kwargs.size {
                    let k = *kwargs.keys.add(idx);
                    let v = *kwargs.vals.add(idx);
                    if !k.is_null() && !v.is_null() {
                        let key = CStr::from_ptr(k).to_string_lossy();
                        let val = CStr::from_ptr(v).to_string_lossy();
                        pairs.push(format!("{key}={val}"));
                    }
                }
                results.push(pairs.join(","));
            }
            (self.api.kwargs_list_clear)(list, count);
        }
        Ok(results)
    }

    /// Open a `SoapySDR` device via its string arguments (e.g., `"driver=sdrplay"`).
    pub fn open_device(self: &Arc<Self>, args: &str) -> Result<SoapyDevice, HwError> {
        let c_args = CString::new(args)
            .map_err(|_| HwError::DeviceError("SoapySDR args contain NUL byte".to_string()))?;
        // SAFETY: `c_args` is NUL-terminated.
        let dev = unsafe { (self.api.make_str_args)(c_args.as_ptr()) };
        if dev.is_null() {
            return Err(HwError::Unavailable(format!(
                "SoapySDRDevice_makeStrArgs('{args}') returned NULL"
            )));
        }

        let c_fmt = CString::new(SOAPY_SDR_CF32).expect("static format");
        let channel: usize = 0;
        // SAFETY: `dev` is valid, `c_fmt` is NUL-terminated, `channel` points to 1 element.
        let stream = unsafe {
            (self.api.setup_stream)(
                dev,
                SOAPY_SDR_RX,
                c_fmt.as_ptr(),
                &raw const channel,
                1,
                ptr::null(),
            )
        };
        if stream.is_null() {
            // SAFETY: clean up opened device before returning error.
            unsafe {
                let _ = (self.api.unmake)(dev);
            }
            return Err(HwError::Unavailable(format!(
                "SoapySDRDevice_setupStream failed for '{args}'"
            )));
        }

        // SAFETY: `dev` and `stream` are valid.
        let act_rc = unsafe { (self.api.activate_stream)(dev, stream, 0, 0, 0) };
        if act_rc != 0 {
            // SAFETY: deactivate/unmake on failure.
            unsafe {
                let _ = (self.api.close_stream)(dev, stream);
                let _ = (self.api.unmake)(dev);
            }
            return Err(HwError::Unavailable(format!(
                "SoapySDRDevice_activateStream failed with code {act_rc}"
            )));
        }

        let info = DeviceInfo {
            id: format!("soapy:{args}"),
            label: format!("SoapySDR ({args})"),
            driver: "soapy-dlopen".to_string(),
            min_freq_hz: 0,
            max_freq_hz: 6_000_000_000,
            max_sample_rate_hz: 20_000_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(SoapyDevice {
            lib: Arc::clone(self),
            dev,
            stream,
            info,
            center_freq_hz: 100_000_000,
            sample_rate_hz: 2_048_000,
            sample_cursor: 0,
            sequence: 0,
        })
    }
}

/// Active RX device opened through runtime-loaded `libSoapySDR`.
pub struct SoapyDevice {
    lib: Arc<SoapyLibrary>,
    dev: *mut SoapyDeviceRaw,
    stream: *mut SoapyStreamRaw,
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    sample_cursor: u64,
    sequence: u64,
}

// SAFETY: `SoapyDevice` uniquely owns its device and stream pointers and frees them on Drop.
unsafe impl Send for SoapyDevice {}

impl SdrBackend for SoapyDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        if center_freq_hz == 0 {
            return Err(HwError::DeviceError(
                "SoapySDR frequency must be greater than 0 Hz".to_string(),
            ));
        }
        // SAFETY: `self.dev` is valid.
        let rc = unsafe {
            (self.lib.api.set_frequency)(
                self.dev,
                SOAPY_SDR_RX,
                0,
                center_freq_hz as c_double,
                ptr::null(),
            )
        };
        if rc != 0 {
            return Err(HwError::DeviceError(format!(
                "SoapySDRDevice_setFrequency failed with code {rc}"
            )));
        }
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        // SAFETY: `self.dev` is valid.
        let rc = unsafe {
            (self.lib.api.set_sample_rate)(self.dev, SOAPY_SDR_RX, 0, f64::from(sample_rate_hz))
        };
        if rc != 0 {
            return Err(HwError::DeviceError(format!(
                "SoapySDRDevice_setSampleRate failed with code {rc}"
            )));
        }
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        match gain_db {
            None => {
                // SAFETY: `self.dev` is valid.
                let rc = unsafe { (self.lib.api.set_gain_mode)(self.dev, SOAPY_SDR_RX, 0, true) };
                if rc != 0 {
                    return Err(HwError::DeviceError(format!(
                        "SoapySDRDevice_setGainMode(true) failed with code {rc}"
                    )));
                }
                Ok(())
            }
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::DeviceError(format!(
                        "SoapySDR gain must be finite, got {db}"
                    )));
                }
                // SAFETY: `self.dev` is valid.
                let rc = unsafe { (self.lib.api.set_gain_mode)(self.dev, SOAPY_SDR_RX, 0, false) };
                if rc != 0 {
                    return Err(HwError::DeviceError(format!(
                        "SoapySDRDevice_setGainMode(false) failed with code {rc}"
                    )));
                }
                // SAFETY: `self.dev` is valid.
                let rc =
                    unsafe { (self.lib.api.set_gain)(self.dev, SOAPY_SDR_RX, 0, f64::from(db)) };
                if rc != 0 {
                    return Err(HwError::DeviceError(format!(
                        "SoapySDRDevice_setGain failed with code {rc}"
                    )));
                }
                Ok(())
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_SOAPY_BLOCK_SAMPLES {
            return Err(HwError::DeviceError(format!(
                "SoapySDR read_block size {num_samples} exceeds limit {MAX_SOAPY_BLOCK_SAMPLES}"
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
        let mut samples = vec![Complex32::new(0.0, 0.0); num_samples];
        let buff_ptr = samples.as_mut_ptr().cast::<c_void>();
        let mut flags: c_int = 0;
        let mut time_ns: c_longlong = 0;

        // SAFETY: `buff_ptr` points to `num_samples` CF32 elements (`[f32; 2]`).
        let got = unsafe {
            (self.lib.api.read_stream)(
                self.dev,
                self.stream,
                &raw const buff_ptr,
                num_samples,
                &raw mut flags,
                &raw mut time_ns,
                250_000,
            )
        };
        if got < 0 {
            return Err(HwError::DeviceError(format!(
                "SoapySDRDevice_readStream failed with code {got}"
            )));
        }
        samples.truncate(got as usize);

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

impl Drop for SoapyDevice {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            if !self.stream.is_null() {
                // SAFETY: `self.dev` and `self.stream` are uniquely owned and closed once.
                unsafe {
                    let _ = (self.lib.api.deactivate_stream)(self.dev, self.stream, 0, 0);
                    let _ = (self.lib.api.close_stream)(self.dev, self.stream);
                }
                self.stream = ptr::null_mut();
            }
            // SAFETY: `self.dev` is uniquely owned and unmade once.
            unsafe {
                let _ = (self.lib.api.unmake)(self.dev);
            }
            self.dev = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_soapy_library_returns_clean_unavailable_error() {
        let err = SoapyLibrary::load_from_name("libDefinitelyMissingSoapySDR_cq_test.so")
            .err()
            .expect("expected missing library error");
        assert!(matches!(err, HwError::Unavailable(_)));
    }
}
