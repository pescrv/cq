//! SDR hardware abstraction, deterministic `SimDevice`, `SigMF` v1.0.0 streaming,
//! `rtl_tcp` client, pure-Rust `PlutoSDR` `iiod` client, `SpyServerSource` client,
//! cross-platform host diagnostics, feature-gated C/dlopen backends,
//! and mandatory ITU `TxSafetyInterlock`.

pub mod doctor;
pub mod pluto_iiod;
pub mod rtl_tcp;
pub mod sigmf;
pub mod sim;
pub mod spyserver;
mod time;

#[cfg(feature = "hw-rtlsdr")]
pub mod rtlsdr;

#[cfg(feature = "hw-rtlsdr-c")]
pub mod rtlsdr_c;

#[cfg(feature = "hw-hackrf")]
pub mod hackrf_c;

#[cfg(feature = "hw-airspy")]
pub mod airspy_c;

#[cfg(feature = "hw-airspyhf")]
pub mod airspyhf_c;

#[cfg(feature = "hw-soapy-dlopen")]
pub mod soapy_dlopen;

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, ItuRegion};
use thiserror::Error;

pub use doctor::{
    check_backend_capabilities, check_linux_dvb_modules, check_linux_udev_rules, check_macos_host,
    check_usb_sdr_devices, check_windows_host, classify_usb_sdr, detect_known_usb_devices,
    parse_proc_modules_dvb, parse_sysfs_usb_entry, run_host_diagnostics, UsbSdrDevice, UsbSdrKind,
};
pub use pluto_iiod::{
    ad9361_ci16_le_to_complex, Ad9361FirProfile, IioDirection, PlutoGainMode, PlutoIiodClient,
    AD9361_ADC_FULL_SCALE, AD9361_TAPS_DECIM2_64, AD9361_TAPS_DECIM4_64, DEFAULT_IIOD_PORT,
    DEFAULT_IIOD_TIMEOUT, PLUTO_DEFAULT_BUFFER_SAMPLES, PLUTO_FIR_DECIM2, PLUTO_FIR_DECIM4,
    PLUTO_PHY_DEVICE, PLUTO_RX_DEVICE, PLUTO_RX_IQ_MASK, PLUTO_TX_DEVICE,
};
pub use rtl_tcp::{
    RtlTcpCommand, RtlTcpDongleInfo, RtlTcpSource, RtlTcpTunerType, DEFAULT_RTL_TCP_TIMEOUT,
    RTL_TCP_HEADER_LEN, RTL_TCP_MAGIC,
};
pub use sigmf::{
    ci16_le_to_complex, complex_to_ci16_le, complex_to_cu8, cu8_to_complex, SigMfAnnotation,
    SigMfCapture, SigMfDataType, SigMfGlobal, SigMfMeta, SigMfPathPair, SigMfSink, SigMfSource,
    SIGMF_VERSION,
};
pub use sim::{SimCarrier, SimDevice, DEFAULT_SIM_SEED};
pub use spyserver::{
    decode_int16_iq, decode_uint8_iq, encode_get_setting, encode_hello, encode_set_setting,
    SpyServerClientSync, SpyServerDeviceInfo, SpyServerDeviceType, SpyServerIqFormat,
    SpyServerMessageHeader, SpyServerSource, CMD_GET_SETTING, CMD_HELLO, CMD_PING, CMD_SET_SETTING,
    DEFAULT_SPYSERVER_PORT, DEFAULT_SPYSERVER_TIMEOUT, MSG_TYPE_CLIENT_SYNC, MSG_TYPE_DEVICE_INFO,
    MSG_TYPE_FLOAT_IQ, MSG_TYPE_INT16_IQ, MSG_TYPE_INT24_IQ, MSG_TYPE_PONG, MSG_TYPE_UINT8_FFT,
    MSG_TYPE_UINT8_IQ, SETTING_FFT_DB_OFFSET, SETTING_FFT_DB_RANGE, SETTING_FFT_DECIMATION,
    SETTING_FFT_DISPLAY_PIXELS, SETTING_FFT_FORMAT, SETTING_FFT_FREQUENCY, SETTING_GAIN,
    SETTING_IQ_DECIMATION, SETTING_IQ_DIGITAL_GAIN, SETTING_IQ_FORMAT, SETTING_IQ_FREQUENCY,
    SETTING_STREAMING_ENABLED, SETTING_STREAMING_MODE, SPYSERVER_CLIENT_SYNC_LEN,
    SPYSERVER_CMD_HEADER_LEN, SPYSERVER_DEVICE_INFO_LEN, SPYSERVER_MSG_HEADER_LEN,
    SPYSERVER_PROTOCOL_VERSION, STREAM_FORMAT_FLOAT, STREAM_FORMAT_INT16, STREAM_FORMAT_INT24,
    STREAM_FORMAT_INVALID, STREAM_FORMAT_UINT8, STREAM_MODE_AF_ONLY, STREAM_MODE_FFT_ONLY,
    STREAM_MODE_IQ_FFT, STREAM_MODE_IQ_ONLY,
};
pub use time::{format_utc, now_unix_s, parse_utc, BlockTime, SampleClock, MAX_CLOCK_LAG_S};

/// Hardware layer errors.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum HwError {
    #[error("TX blocked by regional interlock ({region:?}): {freq_hz} Hz is outside legal amateur allocations")]
    TxOutOfBand { region: ItuRegion, freq_hz: u64 },
    #[error("TX blocked: time-out timer exceeded ({elapsed_secs}s >= {max_secs}s)")]
    TxTimeoutExceeded { elapsed_secs: u32, max_secs: u32 },
    #[error("TX aborted: dead-man's switch expired ({idle_ms} ms > {timeout_ms} ms)")]
    DeadmanExpired { idle_ms: u64, timeout_ms: u64 },
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("device unavailable: {0}")]
    Unavailable(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("invalid SigMF recording: {0}")]
    InvalidSigMf(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("end of IQ stream")]
    EndOfStream,
    #[error("hardware device error: {0}")]
    DeviceError(String),
}

/// Short write timeout used during best-effort socket teardown in `Drop`.
pub(crate) const DROP_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);

/// Connect to a TCP SDR endpoint with a non-zero connect/read/write timeout,
/// trying each resolved address until one succeeds.
pub(crate) fn connect_tcp_with_timeout(
    driver: &str,
    addr: impl ToSocketAddrs,
    timeout: Duration,
) -> Result<TcpStream, HwError> {
    if timeout.is_zero() {
        return Err(HwError::Unavailable(format!(
            "{driver} timeout must be greater than zero"
        )));
    }
    let addrs: Vec<_> = addr
        .to_socket_addrs()
        .map_err(|err| HwError::Unavailable(format!("failed to resolve {driver} address: {err}")))?
        .collect();
    if addrs.is_empty() {
        return Err(HwError::Unavailable(format!(
            "{driver} address resolved to no sockets"
        )));
    }
    let mut last_err = None;
    let mut connected = None;
    for sock_addr in addrs {
        match TcpStream::connect_timeout(&sock_addr, timeout) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(err) => {
                last_err = Some((sock_addr, err));
            }
        }
    }
    let Some(stream) = connected else {
        let (sock_addr, err) = last_err.expect("addrs is non-empty");
        return Err(HwError::Unavailable(format!(
            "failed to connect to {driver} at {sock_addr}: {err}"
        )));
    };
    stream.set_read_timeout(Some(timeout)).map_err(|err| {
        HwError::Unavailable(format!("failed to set {driver} read timeout: {err}"))
    })?;
    stream.set_write_timeout(Some(timeout)).map_err(|err| {
        HwError::Unavailable(format!("failed to set {driver} write timeout: {err}"))
    })?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Validate sample rate against RTL2832U / `librtlsdr` supported windows
/// (`225_001..=300_000` Hz and `900_001..=3_200_000` Hz).
pub(crate) fn validate_rtlsdr_sample_rate(sample_rate_hz: u32) -> Result<(), HwError> {
    if (225_001..=300_000).contains(&sample_rate_hz)
        || (900_001..=3_200_000).contains(&sample_rate_hz)
    {
        Ok(())
    } else {
        Err(HwError::InvalidSampleRate(sample_rate_hz))
    }
}

/// Typical `(min_freq_hz, max_freq_hz)` bounds for standard RTL-SDR tuner IC codes.
pub(crate) const fn rtlsdr_tuner_freq_bounds(tuner_code: u32) -> (u64, u64) {
    match tuner_code {
        1 => (52_000_000, 2_200_000_000), // E4000
        2 => (22_000_000, 948_600_000),   // FC0012
        3 => (22_000_000, 1_100_000_000), // FC0013
        4 => (146_000_000, 924_000_000),  // FC2580
        6 => (500_000, 1_766_000_000),    // R828D (Blog V4 HF upconverter capable)
        _ => (24_000_000, 1_766_000_000), // R820T / unknown
    }
}

/// Maximum DDC frequency supported in RTL2832U direct sampling mode (28.8 MHz crystal).
pub(crate) const RTLSDR_DIRECT_SAMPLING_MAX_HZ: u64 = 28_800_000;

/// Snap/clamp a requested gain in dB to the nearest supported tuner gain in tenths of a dB.
///
/// Returns `None` if `gain_db` is non-finite, overflows `i32` tenth-dB range, or `gains_tenth_db` is empty.
#[cfg_attr(not(any(feature = "hw-rtlsdr-c", test)), allow(dead_code))]
pub(crate) fn nearest_supported_gain_tenth_db(gain_db: f32, gains_tenth_db: &[i32]) -> Option<i32> {
    if !gain_db.is_finite() || gains_tenth_db.is_empty() {
        return None;
    }
    let scaled = (f64::from(gain_db) * 10.0).round();
    if !scaled.is_finite() {
        return None;
    }
    let target = scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    gains_tenth_db
        .iter()
        .copied()
        .min_by_key(|&candidate| candidate.abs_diff(target))
}

/// Unified trait isolating hardware drivers (including GPL `rtl-sdr-blog` behind `hw-rtlsdr-c`
/// and runtime-loaded `libSoapySDR` behind `hw-soapy-dlopen`).
pub trait SdrBackend: Send {
    fn info(&self) -> &DeviceInfo;
    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError>;
    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError>;
    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError>;
    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError>;

    /// Time of the block [`Self::read_block`] returned last. Sources that replay a recording
    /// must override this, so that a copy keeps the original time instead of the present.
    fn block_time(&self) -> BlockTime {
        BlockTime::Now
    }

    /// `core:hw` of a recording of this source. Replaying sources must return the original.
    fn recording_hw(&self) -> Option<String> {
        Some(self.info().label.clone())
    }
}

/// Legal amateur allocation table enforced at the lowest TX hardware boundary.
fn legal_amateur_bands_hz(region: ItuRegion) -> &'static [(u64, u64)] {
    match region {
        ItuRegion::ItuR1Es => &[
            (1_810_000, 1_850_000),
            (3_500_000, 3_800_000),
            (5_351_500, 5_366_500),
            (7_000_000, 7_200_000), // ITU-R1 strictly stops at 7.200 MHz
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 52_000_000),
            (144_000_000, 146_000_000), // ITU-R1 strictly stops at 146.000 MHz
            (430_000_000, 440_000_000),
        ],
        ItuRegion::ItuR2Us => &[
            (1_800_000, 2_000_000),
            (3_500_000, 4_000_000),
            (7_000_000, 7_300_000),
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 54_000_000),
            (144_000_000, 148_000_000),
            (420_000_000, 450_000_000),
        ],
        ItuRegion::ItuR3Jp => &[
            (1_800_000, 1_912_500),
            (3_500_000, 3_805_000),
            (7_000_000, 7_200_000),
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 54_000_000),
            (144_000_000, 146_000_000),
            (430_000_000, 440_000_000),
        ],
    }
}

/// Hardware-layer safety guard preventing illegal or runaway transmissions.
#[derive(Debug, Clone)]
pub struct TxSafetyInterlock {
    region: ItuRegion,
    tot_max_secs: u32,
    deadman_timeout_ms: u64,
}

impl TxSafetyInterlock {
    pub const DEFAULT_TOT_SECS: u32 = 180;
    pub const DEFAULT_DEADMAN_MS: u64 = 500;

    pub fn new(region: ItuRegion) -> Self {
        Self {
            region,
            tot_max_secs: Self::DEFAULT_TOT_SECS,
            deadman_timeout_ms: Self::DEFAULT_DEADMAN_MS,
        }
    }

    pub fn with_limits(region: ItuRegion, tot_max_secs: u32, deadman_timeout_ms: u64) -> Self {
        Self {
            region,
            tot_max_secs,
            deadman_timeout_ms,
        }
    }

    pub fn region(&self) -> ItuRegion {
        self.region
    }

    pub fn deadman_timeout_ms(&self) -> u64 {
        self.deadman_timeout_ms
    }

    pub fn validate_tx_frequency(&self, freq_hz: u64) -> Result<(), HwError> {
        let allowed = legal_amateur_bands_hz(self.region)
            .iter()
            .any(|&(lo, hi)| freq_hz >= lo && freq_hz <= hi);
        if allowed {
            Ok(())
        } else {
            Err(HwError::TxOutOfBand {
                region: self.region,
                freq_hz,
            })
        }
    }

    pub fn check_runtime_limits(
        &self,
        elapsed_secs: u32,
        heartbeat_idle_ms: u64,
    ) -> Result<(), HwError> {
        if elapsed_secs >= self.tot_max_secs {
            return Err(HwError::TxTimeoutExceeded {
                elapsed_secs,
                max_secs: self.tot_max_secs,
            });
        }
        if heartbeat_idle_ms > self.deadman_timeout_ms || heartbeat_idle_ms == u64::MAX {
            return Err(HwError::DeadmanExpired {
                idle_ms: heartbeat_idle_ms,
                timeout_ms: self.deadman_timeout_ms,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itu_r1_es_rejects_out_of_band_frequencies() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        // Must reject frequencies that legacy studio_tx erroneously allowed:
        assert!(guard.validate_tx_frequency(146_500_000).is_err());
        assert!(guard.validate_tx_frequency(7_250_000).is_err());
        // Must accept legal Spanish amateur frequencies:
        assert!(guard.validate_tx_frequency(145_775_000).is_ok());
        assert!(guard.validate_tx_frequency(7_074_000).is_ok());
        assert!(guard.validate_tx_frequency(438_800_000).is_ok());
    }

    #[test]
    fn itu_r2_us_allows_wider_40m_and_2m_bands() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR2Us);
        assert!(guard.validate_tx_frequency(146_520_000).is_ok());
        assert!(guard.validate_tx_frequency(7_250_000).is_ok());
        assert!(guard.validate_tx_frequency(149_000_000).is_err());
    }

    #[test]
    fn deadman_and_tot_limits_abort_tx() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        assert!(guard.check_runtime_limits(10, 100).is_ok());
        assert_eq!(
            guard.check_runtime_limits(180, 100),
            Err(HwError::TxTimeoutExceeded {
                elapsed_secs: 180,
                max_secs: 180
            })
        );
        assert_eq!(
            guard.check_runtime_limits(10, 501),
            Err(HwError::DeadmanExpired {
                idle_ms: 501,
                timeout_ms: 500
            })
        );
    }

    #[test]
    fn sim_device_produces_continuous_blocks() {
        let mut dev = SimDevice::new(145_775_000, 2_048_000);
        let b0 = dev.read_block(256).expect("b0");
        let b1 = dev.read_block(256).expect("b1");
        assert_eq!(b0.samples.len(), 256);
        assert_eq!(b0.sequence, 0);
        assert_eq!(b1.sequence, 1);
        assert!(!b0.discontinuity);
        assert!(!b1.discontinuity);
        assert_eq!(b0.center_freq_hz, 145_775_000);
    }

    #[test]
    fn tx_safety_interlock_enforces_exact_band_and_timer_boundaries() {
        let r1 = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        assert!(r1.validate_tx_frequency(0).is_err());
        assert!(r1.validate_tx_frequency(u64::MAX).is_err());
        assert!(r1.validate_tx_frequency(7_000_000).is_ok());
        assert!(r1.validate_tx_frequency(6_999_999).is_err());
        assert!(r1.validate_tx_frequency(7_200_000).is_ok());
        assert!(r1.validate_tx_frequency(7_200_001).is_err());
        assert!(r1.validate_tx_frequency(144_000_000).is_ok());
        assert!(r1.validate_tx_frequency(143_999_999).is_err());
        assert!(r1.validate_tx_frequency(146_000_000).is_ok());
        assert!(r1.validate_tx_frequency(146_000_001).is_err());
        assert!(r1.check_runtime_limits(179, 500).is_ok());
        assert!(r1.check_runtime_limits(180, 500).is_err());
        assert!(r1.check_runtime_limits(179, 501).is_err());

        let r2 = TxSafetyInterlock::new(ItuRegion::ItuR2Us);
        assert!(r2.validate_tx_frequency(7_300_000).is_ok());
        assert!(r2.validate_tx_frequency(7_300_001).is_err());
        assert!(r2.validate_tx_frequency(148_000_000).is_ok());
        assert!(r2.validate_tx_frequency(148_000_001).is_err());

        let r3 = TxSafetyInterlock::new(ItuRegion::ItuR3Jp);
        assert!(r3.validate_tx_frequency(1_912_500).is_ok());
        assert!(r3.validate_tx_frequency(1_912_501).is_err());
        assert!(r3.validate_tx_frequency(146_000_000).is_ok());
        assert!(r3.validate_tx_frequency(146_000_001).is_err());
    }

    #[test]
    fn tx_safety_interlock_covers_all_band_edges_and_custom_timer_limits() {
        for region in [ItuRegion::ItuR1Es, ItuRegion::ItuR2Us, ItuRegion::ItuR3Jp] {
            let guard = TxSafetyInterlock::new(region);
            assert_eq!(guard.region(), region);
            assert_eq!(
                guard.validate_tx_frequency(0),
                Err(HwError::TxOutOfBand { region, freq_hz: 0 })
            );
            assert_eq!(
                guard.validate_tx_frequency(u64::MAX),
                Err(HwError::TxOutOfBand {
                    region,
                    freq_hz: u64::MAX,
                })
            );
            for &(lo, hi) in legal_amateur_bands_hz(region) {
                assert_eq!(
                    guard.validate_tx_frequency(lo - 1),
                    Err(HwError::TxOutOfBand {
                        region,
                        freq_hz: lo - 1,
                    }),
                    "{region:?} lower edge - 1"
                );
                assert!(
                    guard.validate_tx_frequency(lo).is_ok(),
                    "{region:?} lower edge {lo}"
                );
                assert!(
                    guard.validate_tx_frequency(hi).is_ok(),
                    "{region:?} upper edge {hi}"
                );
                assert_eq!(
                    guard.validate_tx_frequency(hi + 1),
                    Err(HwError::TxOutOfBand {
                        region,
                        freq_hz: hi + 1,
                    }),
                    "{region:?} upper edge + 1"
                );
            }
        }

        // Zero TOT fails closed immediately at elapsed_secs == 0.
        let zero_tot = TxSafetyInterlock::with_limits(ItuRegion::ItuR1Es, 0, 500);
        assert_eq!(
            zero_tot.check_runtime_limits(0, 0),
            Err(HwError::TxTimeoutExceeded {
                elapsed_secs: 0,
                max_secs: 0,
            })
        );

        // Zero deadman permits exact 0 ms idle and rejects 1 ms idle.
        let zero_dm = TxSafetyInterlock::with_limits(ItuRegion::ItuR1Es, 10, 0);
        assert_eq!(zero_dm.deadman_timeout_ms(), 0);
        assert!(zero_dm.check_runtime_limits(9, 0).is_ok());
        assert_eq!(
            zero_dm.check_runtime_limits(9, 1),
            Err(HwError::DeadmanExpired {
                idle_ms: 1,
                timeout_ms: 0,
            })
        );

        // TOT takes deterministic precedence when both limits are exceeded.
        let both = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        assert_eq!(
            both.check_runtime_limits(180, 999),
            Err(HwError::TxTimeoutExceeded {
                elapsed_secs: 180,
                max_secs: 180,
            })
        );

        // Saturated u64::MAX / u32::MAX counters always fail closed even with max limits.
        let max_limits = TxSafetyInterlock::with_limits(ItuRegion::ItuR1Es, u32::MAX, u64::MAX);
        assert!(max_limits
            .check_runtime_limits(u32::MAX - 1, u64::MAX - 1)
            .is_ok());
        assert_eq!(
            max_limits.check_runtime_limits(u32::MAX, 0),
            Err(HwError::TxTimeoutExceeded {
                elapsed_secs: u32::MAX,
                max_secs: u32::MAX,
            })
        );
        assert_eq!(
            max_limits.check_runtime_limits(0, u64::MAX),
            Err(HwError::DeadmanExpired {
                idle_ms: u64::MAX,
                timeout_ms: u64::MAX,
            })
        );
    }

    #[test]
    fn rtlsdr_shared_rate_freq_and_gain_helpers_enforce_bounds() {
        for bad in [0, 100_000, 225_000, 300_001, 500_000, 900_000, 3_200_001] {
            assert_eq!(
                validate_rtlsdr_sample_rate(bad),
                Err(HwError::InvalidSampleRate(bad)),
                "expected invalid sample rate {bad}"
            );
        }
        for good in [
            225_001, 250_000, 300_000, 900_001, 1_024_000, 2_048_000, 3_200_000,
        ] {
            assert!(
                validate_rtlsdr_sample_rate(good).is_ok(),
                "expected valid sample rate {good}"
            );
        }

        assert_eq!(rtlsdr_tuner_freq_bounds(1), (52_000_000, 2_200_000_000));
        assert_eq!(rtlsdr_tuner_freq_bounds(2), (22_000_000, 948_600_000));
        assert_eq!(rtlsdr_tuner_freq_bounds(3), (22_000_000, 1_100_000_000));
        assert_eq!(rtlsdr_tuner_freq_bounds(4), (146_000_000, 924_000_000));
        assert_eq!(rtlsdr_tuner_freq_bounds(5), (24_000_000, 1_766_000_000));
        assert_eq!(rtlsdr_tuner_freq_bounds(6), (500_000, 1_766_000_000));

        // Representative R820T / R828D tenth-dB gain table.
        let r820t_gains = [
            0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280, 297, 328, 338,
            364, 372, 386, 402, 421, 434, 439, 445, 480, 496,
        ];
        assert_eq!(
            nearest_supported_gain_tenth_db(42.1, &r820t_gains),
            Some(421)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(42.5, &r820t_gains),
            Some(421)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(-20.0, &r820t_gains),
            Some(0)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(99.0, &r820t_gains),
            Some(496)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(f32::MAX, &r820t_gains),
            Some(496)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(f32::MIN, &r820t_gains),
            Some(0)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(f32::NAN, &r820t_gains),
            None
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(f32::INFINITY, &r820t_gains),
            None
        );
        assert_eq!(nearest_supported_gain_tenth_db(10.0, &[]), None);

        // Negative E4000 gains and unsorted table input.
        let e4000_sample = [490, -10, 15, 115];
        assert_eq!(
            nearest_supported_gain_tenth_db(-5.0, &e4000_sample),
            Some(-10)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(0.0, &e4000_sample),
            Some(-10)
        );
        assert_eq!(
            nearest_supported_gain_tenth_db(1.0, &e4000_sample),
            Some(15)
        );
    }

    #[test]
    fn connect_tcp_with_timeout_rejects_zero_timeout() {
        let err = connect_tcp_with_timeout("test", "127.0.0.1:1", Duration::ZERO)
            .expect_err("zero timeout must fail");
        assert!(matches!(err, HwError::Unavailable(_)));
    }
}
