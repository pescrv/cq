//! Streaming receive front end: wideband IQ at any rate and offset in, whatever a decoder or a
//! listener needs out.
//!
//! ```text
//! IQ -> NCO -> half-band cascade -> channel filter + exact-rate resampler -> demodulator -> decoder
//! ```
//!
//! What each decoder needs is declared by [`DecoderSpec::input`]; this module only implements the
//! declared kinds. [`DecodeSession`] runs one decoder, [`AudioReceiver`] produces 48 kHz audio.
//! Neither knows where samples come from, so the CLI, `serve` and MCP can share them.

use std::collections::VecDeque;
use std::f64::consts::{PI, TAU};
use std::fmt;

use cq_decoders::meteor_lrpt::{MsuMrImager, MsuMrOutput};
use cq_decoders::{
    DecodedEvent, DecoderInput, DecoderKind, DecoderRegistry, DecoderSpec, DiscriminatorShaping,
    StreamingDecoder, UtcWindowedDecoder,
};
use cq_dsp::demod::{AmDemod, AmMode, NfmConfig, NfmDemod, WfmDemod};
use cq_dsp::{FmDiscriminator, HalfBandCascade, HalfBandOrder};
use num_complex::{Complex32, Complex64};

/// Audio rate produced by [`AudioReceiver`].
pub const AUDIO_RATE_HZ: u32 = 48_000;

/// Fractional-delay phases stored by [`Resampler`] (linearly interpolated, about -80 dB error).
const PHASES: usize = 64;
/// Kaiser window shape for roughly 70 dB stop-band attenuation.
const KAISER_BETA: f64 = 6.76;
/// `taps = KAISER_LENGTH * rate / transition_width` for that attenuation.
const KAISER_LENGTH: f64 = 4.32;
/// Largest input chunk processed at once, which bounds the scratch buffers.
const MAX_CHUNK: usize = 65_536;
/// Silence appended by [`DecodeSession::finish`] so messages at the very end leave the decoder.
const TAIL_SECONDS: f64 = 0.25;

const ZERO: Complex32 = Complex32::new(0.0, 0.0);

/// Reasons a front end cannot be built for the requested tuning.
#[derive(Debug, Clone, PartialEq)]
pub enum FrontEndError {
    UnknownDecoder(String),
    InvalidSampleRate,
    /// The requested channel is not completely inside the captured spectrum.
    OutsidePassband {
        freq_hz: u64,
        bandwidth_hz: f64,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    },
    /// The decoder needs IQ and only audio is available.
    NeedsIq(&'static str),
}

impl fmt::Display for FrontEndError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDecoder(id) => write!(f, "unknown decoder '{id}'"),
            Self::InvalidSampleRate => f.write_str("sample rate must be greater than 0"),
            Self::OutsidePassband {
                freq_hz,
                bandwidth_hz,
                sample_rate_hz,
                ..
            } => {
                let mhz = *freq_hz as f64 / 1e6;
                let reach_hz = (f64::from(*sample_rate_hz) - bandwidth_hz) / 2.0;
                if reach_hz > 0.0 {
                    write!(
                        f,
                        "{mhz} MHz is outside the captured spectrum: tune within {:.0} kHz of it",
                        (reach_hz / 1e3).floor()
                    )
                } else {
                    write!(
                        f,
                        "{mhz} MHz is outside the captured spectrum: raise the sample rate"
                    )
                }
            }
            Self::NeedsIq(id) => write!(
                f,
                "decoder '{id}' requires complex IQ input (SigMF, cu8, cf32, or ci16), not audio"
            ),
        }
    }
}

impl std::error::Error for FrontEndError {}

/// Complex oscillator with double-precision phase, so long captures do not drift.
struct Rotator {
    phasor: Complex64,
    step: Complex64,
}

impl Rotator {
    fn new(shift_hz: f64, sample_rate_hz: f64) -> Self {
        Self {
            phasor: Complex64::new(1.0, 0.0),
            step: Complex64::from_polar(1.0, TAU * shift_hz / sample_rate_hz),
        }
    }

    fn next(&mut self) -> Complex32 {
        let now = self.phasor;
        self.phasor *= self.step;
        Complex32::new(now.re as f32, now.im as f32)
    }

    /// Removes accumulated magnitude error; called once per chunk.
    fn renormalize(&mut self) {
        self.phasor /= self.phasor.norm();
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..40 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

/// Streaming low-pass filter and arbitrary-ratio resampler (Kaiser windowed sinc, polyphase).
/// Output sample 0 is aligned with input sample 0.
struct Resampler {
    /// `(PHASES + 1)` rows of `taps` coefficients.
    bank: Vec<f32>,
    taps: usize,
    step: f64,
    /// Position of the next output, in input samples from the start of `buf`'s centre tap.
    pos: f64,
    buf: Vec<Complex32>,
}

impl Resampler {
    fn new(in_rate: f64, out_rate: f64, pass_hz: f64, stop_hz: f64) -> Self {
        let stop_hz = stop_hz.max(pass_hz + in_rate * 1.0e-3);
        let half = (KAISER_LENGTH * in_rate / (stop_hz - pass_hz) / 2.0)
            .ceil()
            .max(4.0) as usize;
        let taps = 2 * half;
        let cutoff = ((pass_hz + stop_hz) * 0.5 / in_rate).min(0.5);
        let i0_beta = bessel_i0(KAISER_BETA);
        let mut bank = Vec::with_capacity((PHASES + 1) * taps);
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|k| {
                    let t = k as f64 - (half as f64 - 1.0) - frac;
                    let sinc = if t.abs() < 1.0e-9 {
                        2.0 * cutoff
                    } else {
                        (TAU * cutoff * t).sin() / (PI * t)
                    };
                    let w = (1.0 - (t / half as f64).powi(2)).max(0.0).sqrt();
                    sinc * bessel_i0(KAISER_BETA * w) / i0_beta
                })
                .collect();
            let dc: f64 = row.iter().sum();
            bank.extend(row.iter().map(|c| (c / dc) as f32));
        }
        Self {
            bank,
            taps,
            step: in_rate / out_rate,
            pos: 0.0,
            buf: vec![ZERO; half - 1],
        }
    }

    fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        self.buf.extend_from_slice(input);
        loop {
            let base = self.pos as usize;
            if base + self.taps > self.buf.len() {
                break;
            }
            let phase = (self.pos - base as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let mix = (phase - row as f64) as f32;
            let window = &self.buf[base..base + self.taps];
            let a = &self.bank[row * self.taps..(row + 1) * self.taps];
            let b = &self.bank[(row + 1) * self.taps..(row + 2) * self.taps];
            let ya = dot(window, a);
            let yb = dot(window, b);
            out.push(ya + (yb - ya) * mix);
            self.pos += self.step;
        }
        let consumed = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..consumed);
        self.pos -= consumed as f64;
    }
}

/// Dot product in independent lanes so the compiler can vectorize it.
fn dot(x: &[Complex32], h: &[f32]) -> Complex32 {
    let mut acc = [ZERO; 8];
    let xs = x.chunks_exact(8);
    let hs = h.chunks_exact(8);
    let mut tail = ZERO;
    for (s, &c) in xs.remainder().iter().zip(hs.remainder()) {
        tail += s * c;
    }
    for (xc, hc) in xs.zip(hs) {
        for i in 0..8 {
            acc[i] += xc[i] * hc[i];
        }
    }
    acc.iter().fold(tail, |sum, v| sum + v)
}

/// Real streaming FIR filter.
struct Fir {
    taps: Vec<f32>,
    hist: VecDeque<f32>,
}

impl Fir {
    fn new(taps: impl Iterator<Item = f64>) -> Self {
        let taps: Vec<f64> = taps.collect();
        let dc: f64 = taps.iter().sum();
        let hist = vec![0.0; taps.len()].into();
        Self {
            taps: taps.iter().map(|t| (t / dc) as f32).collect(),
            hist,
        }
    }

    fn low_pass(cutoff_hz: f64, sample_rate_hz: f64) -> Self {
        let half = (1.7 * sample_rate_hz / cutoff_hz).ceil() as i32;
        let fc = cutoff_hz / sample_rate_hz;
        Self::new((-half..=half).map(|n| {
            let t = f64::from(n);
            let sinc = if n == 0 {
                2.0 * fc
            } else {
                (TAU * fc * t).sin() / (PI * t)
            };
            sinc * (0.54 + 0.46 * (PI * t / f64::from(half + 1)).cos())
        }))
    }

    fn root_raised_cosine(symbol_rate_hz: f64, alpha: f64, sample_rate_hz: f64) -> Self {
        let sps = sample_rate_hz / symbol_rate_hz;
        let half = (4.0 * sps).ceil() as i32;
        Self::new((-half..=half).map(|n| {
            let t = f64::from(n) / sps;
            let k = 4.0 * alpha * t;
            if n == 0 {
                1.0 - alpha + 4.0 * alpha / PI
            } else if (k.abs() - 1.0).abs() < 1.0e-9 {
                let x = PI / (4.0 * alpha);
                alpha / 2.0_f64.sqrt() * ((1.0 + 2.0 / PI) * x.sin() + (1.0 - 2.0 / PI) * x.cos())
            } else {
                ((PI * t * (1.0 - alpha)).sin() + k * (PI * t * (1.0 + alpha)).cos())
                    / (PI * t * (1.0 - k * k))
            }
        }))
    }

    fn step(&mut self, x: f32) -> f32 {
        self.hist.pop_front();
        self.hist.push_back(x);
        self.hist.iter().zip(&self.taps).map(|(s, t)| s * t).sum()
    }
}

/// Extracts one channel from wideband IQ as complex baseband at an exact output rate.
pub struct Channelizer {
    mixer: Option<Rotator>,
    cascade: HalfBandCascade,
    resampler: Resampler,
    out_rate_hz: f64,
    mixed: Vec<Complex32>,
    decimated: Vec<Complex32>,
}

impl Channelizer {
    /// `offset_hz` is the channel centre relative to the IQ centre.
    fn new(sample_rate_hz: u32, offset_hz: f64, bandwidth_hz: f64, out_rate_hz: u32) -> Self {
        let fs = f64::from(sample_rate_hz);
        let out = f64::from(out_rate_hz);
        let needed = 2.0 * out.max(bandwidth_hz);
        let mut stages = 0;
        let mut mid_rate = fs;
        while mid_rate / 2.0 >= needed {
            mid_rate /= 2.0;
            stages += 1;
        }
        let lowest = out.min(mid_rate);
        let pass = (bandwidth_hz / 2.0).min(lowest * 0.49);
        // Short skirt against neighbours, and never so long that it aliases into the channel.
        let stop = (pass * 1.35).min(lowest - pass);
        Self {
            mixer: (offset_hz != 0.0).then(|| Rotator::new(-offset_hz, fs)),
            cascade: HalfBandCascade::new(stages, HalfBandOrder::Sharp31, MAX_CHUNK),
            resampler: Resampler::new(mid_rate, out, pass, stop),
            out_rate_hz: out,
            mixed: Vec::new(),
            decimated: Vec::new(),
        }
    }

    pub fn output_rate_hz(&self) -> f64 {
        self.out_rate_hz
    }

    /// Silence long enough to flush the filters.
    fn tail(&self) -> Vec<Complex32> {
        let mid = self.resampler.taps + 64;
        vec![ZERO; mid * self.cascade.decimation_factor()]
    }

    /// Appends the channel's baseband samples to `out`.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        for chunk in iq.chunks(MAX_CHUNK) {
            self.mixed.clear();
            let finite = chunk.iter().map(|&s| if s.is_finite() { s } else { ZERO });
            if let Some(osc) = self.mixer.as_mut() {
                self.mixed.extend(finite.map(|s| s * osc.next()));
                osc.renormalize();
            } else {
                self.mixed.extend(finite);
            }
            self.decimated.clear();
            self.decimated.resize(
                chunk.len().div_ceil(self.cascade.decimation_factor()) + 1,
                ZERO,
            );
            let n = self.cascade.process(&self.mixed, &mut self.decimated);
            self.resampler.process(&self.decimated[..n], out);
        }
    }
}

/// Checks that a channel lies inside the captured spectrum and returns its offset in Hz.
fn channel_offset_hz(
    freq_hz: f64,
    bandwidth_hz: f64,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<f64, FrontEndError> {
    if sample_rate_hz == 0 {
        return Err(FrontEndError::InvalidSampleRate);
    }
    let offset = freq_hz - center_freq_hz as f64;
    if offset.abs() + bandwidth_hz / 2.0 > f64::from(sample_rate_hz) / 2.0 {
        return Err(FrontEndError::OutsidePassband {
            freq_hz: freq_hz.max(0.0) as u64,
            bandwidth_hz,
            center_freq_hz,
            sample_rate_hz,
        });
    }
    Ok(offset)
}

/// Turns channel baseband into the sample stream declared by [`DecoderInput`].
enum Demodulator {
    Fm {
        disc: FmDiscriminator,
        gain: f32,
        shaping: Option<Fir>,
    },
    Am {
        mean: f32,
        alpha: f32,
    },
    Usb {
        osc: Rotator,
        gain: Option<f32>,
    },
    Iq {
        power: f32,
        /// Zero disables power normalization.
        alpha: f32,
    },
}

impl Demodulator {
    fn new(input: DecoderInput, rate_hz: f64) -> Self {
        let fm = |full_scale_hz: f32, shaping| Self::Fm {
            disc: FmDiscriminator::new(),
            gain: (rate_hz / TAU) as f32 / full_scale_hz,
            shaping,
        };
        match input {
            DecoderInput::FmDiscriminator {
                full_scale_hz,
                shaping,
                ..
            } => fm(
                full_scale_hz,
                match shaping {
                    DiscriminatorShaping::None => None,
                    DiscriminatorShaping::LowPass { cutoff_hz } => {
                        Some(Fir::low_pass(f64::from(cutoff_hz), rate_hz))
                    }
                    DiscriminatorShaping::RootRaisedCosine {
                        symbol_rate_hz,
                        alpha,
                    } => Some(Fir::root_raised_cosine(
                        f64::from(symbol_rate_hz),
                        f64::from(alpha),
                        rate_hz,
                    )),
                },
            ),
            DecoderInput::FmAudio { full_scale_hz, .. } => fm(full_scale_hz, None),
            DecoderInput::AmEnvelope { .. } => Self::Am {
                mean: 0.0,
                alpha: (1.0 / rate_hz) as f32,
            },
            DecoderInput::UsbAudio {
                low_hz, high_hz, ..
            } => Self::Usb {
                osc: Rotator::new(f64::from(low_hz + high_hz) / 2.0, rate_hz),
                gain: None,
            },
            DecoderInput::ComplexIq {
                normalize_power, ..
            } => Self::Iq {
                power: 0.0,
                alpha: if normalize_power {
                    (1.0 / (0.05 * rate_hz)) as f32
                } else {
                    0.0
                },
            },
        }
    }

    fn process(&mut self, baseband: &[Complex32], out: &mut Vec<f32>) {
        match self {
            Self::Fm {
                disc,
                gain,
                shaping,
            } => out.extend(baseband.iter().map(|&s| {
                let x = disc.process_sample(s) * *gain;
                shaping.as_mut().map_or(x, |f| f.step(x))
            })),
            Self::Am { mean, alpha } => {
                if *mean <= 0.0 && !baseband.is_empty() {
                    *mean = baseband.iter().map(|s| s.norm()).sum::<f32>() / baseband.len() as f32;
                }
                out.extend(baseband.iter().map(|s| {
                    let envelope = s.norm();
                    *mean += *alpha * (envelope - *mean);
                    envelope / mean.max(1.0e-12)
                }));
            }
            Self::Usb { osc, gain } => {
                // One fixed gain per stream: an AGC would distort CW keying and FT8 levels.
                if gain.is_none() {
                    let power = baseband.iter().map(Complex32::norm_sqr).sum::<f32>()
                        / baseband.len().max(1) as f32;
                    if power > 0.0 {
                        *gain = Some(0.1 / power.sqrt());
                    }
                }
                let g = gain.unwrap_or(1.0);
                out.extend(baseband.iter().map(|&s| (s * osc.next()).re * g));
                osc.renormalize();
            }
            Self::Iq { power, alpha } => {
                if *alpha > 0.0 && *power <= 0.0 && !baseband.is_empty() {
                    *power = baseband.iter().map(Complex32::norm_sqr).sum::<f32>()
                        / baseband.len() as f32;
                }
                for s in baseband {
                    let mut s = *s;
                    if *alpha > 0.0 {
                        *power += *alpha * (s.norm_sqr() - *power);
                        s /= power.max(1.0e-20).sqrt();
                    }
                    out.push(s.re);
                    out.push(s.im);
                }
            }
        }
    }
}

/// How sample positions map to event timestamps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimeBase {
    /// Unix time of the first sample. FT8/FT4 windows follow UTC slots.
    Utc(f64),
    /// Start time unknown: timestamps are seconds from the first sample.
    Relative,
}

impl TimeBase {
    fn stamp(self, seconds: f64) -> String {
        match self {
            Self::Utc(start) => format_utc(start + seconds),
            Self::Relative => format!("{seconds:.3}s"),
        }
    }
}

/// One decoder instance in a bank that covers unknown symbol phase and carrier offset.
struct Lane {
    decoder: Box<dyn StreamingDecoder>,
    skip: usize,
    bias: f32,
}

/// Streaming decoder(s) fed in short chunks so events get accurate times.
struct StreamSink {
    lanes: Vec<Lane>,
    rate_hz: u32,
    values_per_sample: usize,
    chunk_values: usize,
    pending: Vec<f32>,
    fed_samples: u64,
    scratch: Vec<f32>,
    /// Same-burst candidates from different lanes: `(time, best event)`.
    candidates: VecDeque<(f64, DecodedEvent)>,
}

/// Lanes report the same DMR burst within this time; TDMA bursts are 30 ms apart.
const LANE_MERGE_SECONDS: f64 = 0.015;

impl StreamSink {
    fn new(spec: &DecoderSpec, input: DecoderInput, rate_hz: f64) -> Option<Self> {
        let values_per_sample = match input {
            DecoderInput::ComplexIq { .. } => 2,
            _ => 1,
        };
        // The DMR decoder strobes at a fixed phase with absolute slicing levels, so cover half
        // a symbol in 2-sample steps and +/-650 Hz of tuning error with parallel instances.
        let lanes = if spec.id == "dmr" {
            (0..5)
                .flat_map(|p| [-0.17, -0.08, 0.0, 0.08, 0.17].map(|bias| (p * 2, bias)))
                .collect()
        } else {
            vec![(0, 0.0)]
        };
        let lanes = lanes
            .into_iter()
            .map(|(skip, bias)| {
                DecoderRegistry
                    .create_streaming(spec.id)
                    .map(|decoder| Lane {
                        decoder,
                        skip,
                        bias,
                    })
            })
            .collect::<Option<Vec<_>>>()?;
        let chunk_samples = match spec.id {
            "dmr" => rate_hz * 0.005,
            // Chunk joins cost these decoders a little timing, so make them rare.
            "adsb" | "meteor-lrpt" => rate_hz * 0.05,
            _ => rate_hz * 0.01,
        };
        Some(Self {
            lanes,
            rate_hz: rate_hz.round() as u32,
            values_per_sample,
            chunk_values: chunk_samples.round().max(1.0) as usize * values_per_sample,
            pending: Vec::new(),
            fed_samples: 0,
            scratch: Vec::new(),
            candidates: VecDeque::new(),
        })
    }

    fn set_channel(&mut self, freq_hz: u64) {
        for lane in &mut self.lanes {
            lane.decoder.set_channel_freq_hz(freq_hz);
        }
    }

    fn now(&self) -> f64 {
        self.fed_samples as f64 / f64::from(self.rate_hz)
    }

    fn push(&mut self, samples: &[f32], out: &mut Vec<(f64, DecodedEvent)>) {
        self.pending.extend_from_slice(samples);
        let whole = self.pending.len() / self.chunk_values * self.chunk_values;
        let ready: Vec<f32> = self.pending.drain(..whole).collect();
        for chunk in ready.chunks(self.chunk_values) {
            self.feed(chunk, out);
        }
    }

    fn feed(&mut self, chunk: &[f32], out: &mut Vec<(f64, DecodedEvent)>) {
        self.fed_samples += (chunk.len() / self.values_per_sample) as u64;
        let now = self.now();
        let single = self.lanes.len() == 1;
        for lane in &mut self.lanes {
            let skip = lane.skip.min(chunk.len());
            lane.skip -= skip;
            let events = if single {
                lane.decoder.push_audio_or_iq(chunk, self.rate_hz)
            } else {
                self.scratch.clear();
                self.scratch
                    .extend(chunk[skip..].iter().map(|x| x + lane.bias));
                lane.decoder.push_audio_or_iq(&self.scratch, self.rate_hz)
            };
            if single {
                out.extend(events.into_iter().map(|e| (now, e)));
                continue;
            }
            for event in events {
                merge_candidate(&mut self.candidates, now, event);
            }
        }
        while self
            .candidates
            .front()
            .is_some_and(|(t, _)| now - t > LANE_MERGE_SECONDS)
        {
            out.extend(self.candidates.pop_front());
        }
    }

    fn finish(&mut self, out: &mut Vec<(f64, DecodedEvent)>) {
        let mut rest = std::mem::take(&mut self.pending);
        let tail = (TAIL_SECONDS * f64::from(self.rate_hz)) as usize * self.values_per_sample;
        let total = (rest.len() + tail).next_multiple_of(self.chunk_values);
        let end = self.now()
            + rest.len() as f64 / (self.values_per_sample as f64 * f64::from(self.rate_hz));
        rest.resize(total, 0.0);
        let first = out.len();
        self.push(&rest, out);
        out.extend(self.candidates.drain(..));
        for lane in &mut self.lanes {
            out.extend(lane.decoder.flush_events().into_iter().map(|e| (end, e)));
        }
        // The tail is not part of the capture: do not date events after its end.
        for (t, _) in &mut out[first..] {
            *t = t.min(end);
        }
    }
}

/// Orders duplicate DMR bursts: checksum passed, then fewest sync errors, then best SNR.
fn burst_quality(event: &DecodedEvent) -> (bool, i64, i32) {
    (
        event.payload["crc_valid"] == true,
        -event.payload["hamming_distance"].as_i64().unwrap_or(48),
        event.snr_db_x10.unwrap_or(i32::MIN),
    )
}

fn merge_candidate(queue: &mut VecDeque<(f64, DecodedEvent)>, now: f64, event: DecodedEvent) {
    match queue
        .iter_mut()
        .find(|(t, _)| (now - t).abs() <= LANE_MERGE_SECONDS)
    {
        Some((_, best)) => {
            if burst_quality(&event) > burst_quality(best) {
                *best = event;
            }
        }
        None => queue.push_back((now, event)),
    }
}

/// Slot coverage reported by windowed decoders (FT8/FT4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotStats {
    /// Windows handed to the decoder.
    pub decoded: u32,
    /// UTC slots skipped because the capture did not cover enough of them.
    pub partial: u32,
}

/// Collects audio into decoding windows.
struct WindowSink {
    decoder: Box<dyn UtcWindowedDecoder>,
    rate_hz: f64,
    slot_seconds: f64,
    /// Shortest capture that can hold a whole transmission.
    min_seconds: f64,
    /// Samples of the current window; `buf[0]` is stream sample `buf_start`.
    buf: Vec<f32>,
    buf_start: i64,
    /// Leading silence in `buf` standing in for audio from before the capture started.
    padding: usize,
    aligned: bool,
    recent: VecDeque<(String, f64)>,
    stats: SlotStats,
}

impl WindowSink {
    fn new(spec: &DecoderSpec, rate_hz: f64, time: TimeBase) -> Option<Self> {
        let decoder = DecoderRegistry.create_utc_windowed(spec.id)?;
        let (slot_seconds, min_seconds) = if spec.id == "ft4" {
            (7.5, 5.2)
        } else {
            (15.0, 12.8)
        };
        let padding = match time {
            TimeBase::Utc(start) => (start.rem_euclid(slot_seconds) * rate_hz).round() as usize,
            TimeBase::Relative => 0,
        };
        Some(Self {
            decoder,
            rate_hz,
            slot_seconds,
            min_seconds,
            buf: vec![0.0; padding],
            buf_start: -(padding as i64),
            padding,
            aligned: matches!(time, TimeBase::Utc(_)),
            recent: VecDeque::new(),
            stats: SlotStats::default(),
        })
    }

    fn slot_len(&self) -> usize {
        (self.slot_seconds * self.rate_hz).round() as usize
    }

    /// Without a start time slots can begin anywhere, so windows span two slots and overlap by one.
    fn window_len(&self) -> usize {
        self.slot_len() * if self.aligned { 1 } else { 2 }
    }

    fn push(&mut self, samples: &[f32], time: TimeBase, out: &mut Vec<(f64, DecodedEvent)>) {
        self.buf.extend_from_slice(samples);
        while self.buf.len() >= self.window_len() {
            self.decode(self.window_len(), time, out);
            let slot = self.slot_len();
            self.buf.drain(..slot);
            self.buf_start += slot as i64;
            self.padding = 0;
        }
    }

    fn finish(&mut self, time: TimeBase, out: &mut Vec<(f64, DecodedEvent)>) {
        // Ignore filter tails, and do not search again what the previous two-slot window covered.
        let slack = (0.1 * self.rate_hz) as usize;
        let searched = if !self.aligned && self.stats.decoded > 0 {
            self.slot_len()
        } else {
            self.padding
        };
        if self.buf.len() > searched + slack {
            self.decode(self.buf.len(), time, out);
        }
        self.buf.clear();
    }

    fn decode(&mut self, len: usize, time: TimeBase, out: &mut Vec<(f64, DecodedEvent)>) {
        let captured = (len - self.padding.min(len)) as f64 / self.rate_hz;
        if captured < self.min_seconds {
            self.stats.partial += 1;
            return;
        }
        self.stats.decoded += 1;
        let start = self.buf_start as f64 / self.rate_hz;
        // A transmission needs its full slot in the buffer even if the capture ended early.
        let mut window = self.buf[..len].to_vec();
        window.resize(len.max(self.slot_len()), 0.0);
        let events =
            self.decoder
                .decode_window(&window, self.rate_hz.round() as u32, &time.stamp(start));
        for event in events {
            let message = event.payload["message"].as_str().unwrap_or("").to_string();
            let sent_at = start + 0.5 + event.payload["dt_sec"].as_f64().unwrap_or(0.0);
            if self
                .recent
                .iter()
                .any(|(m, t)| *m == message && (sent_at - t).abs() < 2.0)
            {
                continue;
            }
            self.recent.push_back((message, sent_at));
            if self.recent.len() > 512 {
                self.recent.pop_front();
            }
            // Slot start when it is known, otherwise the estimated start of the transmission.
            out.push((if self.aligned { start } else { sent_at }, event));
        }
    }
}

enum Sink {
    Stream(StreamSink),
    Window(WindowSink),
}

/// Channelizer, demodulator and decoder for one RF channel.
struct Pipeline {
    freq_hz: u64,
    channelizer: Option<Channelizer>,
    demod: Demodulator,
    sink: Sink,
    baseband: Vec<Complex32>,
    demodulated: Vec<f32>,
}

impl Pipeline {
    fn new(
        spec: &DecoderSpec,
        freq_hz: u64,
        channelizer: Option<Channelizer>,
        rate_hz: f64,
        time: TimeBase,
    ) -> Result<Self, FrontEndError> {
        let input = spec.input();
        let sink = match spec.kind {
            DecoderKind::Streaming => StreamSink::new(spec, input, rate_hz).map(Sink::Stream),
            DecoderKind::UtcWindowed => WindowSink::new(spec, rate_hz, time).map(Sink::Window),
        };
        let mut sink = sink.ok_or_else(|| FrontEndError::UnknownDecoder(spec.id.to_string()))?;
        if let Sink::Stream(s) = &mut sink {
            s.set_channel(freq_hz);
        }
        Ok(Self {
            freq_hz,
            channelizer,
            demod: Demodulator::new(input, rate_hz),
            sink,
            baseband: Vec::new(),
            demodulated: Vec::new(),
        })
    }

    fn push_baseband(&mut self, time: TimeBase, out: &mut Vec<(f64, DecodedEvent)>) {
        self.demodulated.clear();
        self.demod.process(&self.baseband, &mut self.demodulated);
        self.push_demodulated(time, out);
    }

    fn push_demodulated(&mut self, time: TimeBase, out: &mut Vec<(f64, DecodedEvent)>) {
        match &mut self.sink {
            Sink::Stream(s) => s.push(&self.demodulated, out),
            Sink::Window(w) => w.push(&self.demodulated, time, out),
        }
    }
}

/// Audio input path, used for recordings that were demodulated elsewhere.
struct AudioInput {
    resampler: Option<Resampler>,
    /// For decoders fed with IQ whose signal is FM: re-modulates the audio.
    fm_phase: Option<(f64, f64)>,
}

/// Standard channels monitored when the user does not name a frequency.
fn default_channels(spec: &DecoderSpec, center_freq_hz: u64, sample_rate_hz: u32) -> Vec<u64> {
    if spec.id == "ais" {
        let bw = spec.input().rf_bandwidth_hz();
        let both: Vec<u64> = [161_975_000_u64, 162_025_000]
            .into_iter()
            .filter(|&f| channel_offset_hz(f as f64, bw, center_freq_hz, sample_rate_hz).is_ok())
            .collect();
        if !both.is_empty() {
            return both;
        }
    }
    vec![center_freq_hz]
}

/// Runs one decoder on a continuous IQ or audio stream.
pub struct DecodeSession {
    pipelines: Vec<Pipeline>,
    audio: Option<AudioInput>,
    time: TimeBase,
    usb_dial_offset_hz: Option<f64>,
}

impl DecodeSession {
    /// Decodes IQ centred on `center_freq_hz`.
    ///
    /// `target_freq_hz` is the signal (or USB dial) frequency. `None` means the IQ centre, except
    /// for AIS, which monitors whichever of its two channels are in the captured spectrum.
    pub fn for_iq(
        spec: &DecoderSpec,
        sample_rate_hz: u32,
        center_freq_hz: u64,
        target_freq_hz: Option<u64>,
        time: TimeBase,
    ) -> Result<Self, FrontEndError> {
        if sample_rate_hz == 0 {
            return Err(FrontEndError::InvalidSampleRate);
        }
        let input = spec.input();
        let bandwidth = input.rf_bandwidth_hz();
        let (rate, shift) = match input {
            DecoderInput::FmDiscriminator { sample_rate_hz, .. }
            | DecoderInput::FmAudio { sample_rate_hz, .. }
            | DecoderInput::AmEnvelope { sample_rate_hz, .. }
            | DecoderInput::ComplexIq { sample_rate_hz, .. } => (sample_rate_hz, 0.0),
            DecoderInput::UsbAudio {
                sample_rate_hz,
                low_hz,
                high_hz,
                dial_offset_hz,
            } => (
                sample_rate_hz,
                f64::from(dial_offset_hz) + f64::from(low_hz + high_hz) / 2.0,
            ),
        };
        let targets = target_freq_hz.map_or_else(
            || default_channels(spec, center_freq_hz, sample_rate_hz),
            |f| vec![f],
        );
        let pipelines = targets
            .into_iter()
            .map(|freq| {
                let offset = channel_offset_hz(
                    freq as f64 + shift,
                    bandwidth,
                    center_freq_hz,
                    sample_rate_hz,
                )?;
                let channelizer = Channelizer::new(sample_rate_hz, offset, bandwidth, rate);
                let out_rate = channelizer.output_rate_hz();
                Pipeline::new(spec, freq, Some(channelizer), out_rate, time)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            pipelines,
            audio: None,
            time,
            usb_dial_offset_hz: match input {
                DecoderInput::UsbAudio { dial_offset_hz, .. } => Some(f64::from(dial_offset_hz)),
                _ => None,
            },
        })
    }

    /// Decodes audio that some other receiver already demodulated from `freq_hz`.
    pub fn for_audio(
        spec: &DecoderSpec,
        sample_rate_hz: u32,
        freq_hz: u64,
        time: TimeBase,
    ) -> Result<Self, FrontEndError> {
        if sample_rate_hz == 0 {
            return Err(FrontEndError::InvalidSampleRate);
        }
        let (rate_hz, fm_deviation_hz) = match spec.input() {
            DecoderInput::FmDiscriminator { sample_rate_hz, .. }
            | DecoderInput::FmAudio { sample_rate_hz, .. }
            | DecoderInput::AmEnvelope { sample_rate_hz, .. }
            | DecoderInput::UsbAudio { sample_rate_hz, .. } => (sample_rate_hz, None),
            // APT recordings are normally exchanged as audio of the 2400 Hz subcarrier.
            DecoderInput::ComplexIq { sample_rate_hz, .. } if spec.id == "noaa-apt" => {
                (sample_rate_hz, Some(17_000.0))
            }
            DecoderInput::ComplexIq { .. } => return Err(FrontEndError::NeedsIq(spec.id)),
        };
        let (fs, out) = (f64::from(sample_rate_hz), f64::from(rate_hz));
        let nyquist = fs.min(out) / 2.0;
        Ok(Self {
            pipelines: vec![Pipeline::new(spec, freq_hz, None, out, time)?],
            audio: Some(AudioInput {
                resampler: (sample_rate_hz != rate_hz)
                    .then(|| Resampler::new(fs, out, nyquist * 0.9, nyquist * 1.1)),
                fm_phase: fm_deviation_hz.map(|dev: f64| (0.0, TAU * dev / out)),
            }),
            time,
            usb_dial_offset_hz: None,
        })
    }

    /// Frequencies being decoded.
    pub fn channel_freqs_hz(&self) -> Vec<u64> {
        self.pipelines.iter().map(|p| p.freq_hz).collect()
    }

    /// FT8/FT4 slot coverage so far, `None` for streaming decoders.
    pub fn slot_stats(&self) -> Option<SlotStats> {
        self.pipelines.iter().find_map(|p| match &p.sink {
            Sink::Window(w) => Some(w.stats),
            Sink::Stream(_) => None,
        })
    }

    /// Feeds the next IQ block. Blocks may have any length.
    pub fn push_iq(&mut self, iq: &[Complex32]) -> Vec<DecodedEvent> {
        let mut events = Vec::new();
        for p in &mut self.pipelines {
            let Some(channelizer) = p.channelizer.as_mut() else {
                continue;
            };
            p.baseband.clear();
            channelizer.process(iq, &mut p.baseband);
            let mut found = Vec::new();
            p.push_baseband(self.time, &mut found);
            events.extend(found.into_iter().map(|(t, e)| (t, p.freq_hz, e)));
        }
        self.finalize(events)
    }

    /// Feeds the next block of audio samples.
    pub fn push_audio(&mut self, samples: &[f32]) -> Vec<DecodedEvent> {
        let (Some(audio), Some(p)) = (self.audio.as_mut(), self.pipelines.first_mut()) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for chunk in samples.chunks(MAX_CHUNK) {
            p.demodulated.clear();
            let finite = chunk.iter().map(|&x| if x.is_finite() { x } else { 0.0 });
            if let Some(r) = audio.resampler.as_mut() {
                let input: Vec<Complex32> = finite.map(|x| Complex32::new(x, 0.0)).collect();
                p.baseband.clear();
                r.process(&input, &mut p.baseband);
                p.demodulated.extend(p.baseband.iter().map(|s| s.re));
            } else {
                p.demodulated.extend(finite);
            }
            if let Some((phase, gain)) = audio.fm_phase.as_mut() {
                let iq: Vec<f32> = p
                    .demodulated
                    .iter()
                    .flat_map(|&x| {
                        *phase = (*phase + *gain * f64::from(x)).rem_euclid(TAU);
                        [phase.cos() as f32, phase.sin() as f32]
                    })
                    .collect();
                p.demodulated = iq;
            }
            p.push_demodulated(self.time, &mut found);
        }
        let freq = p.freq_hz;
        self.finalize(found.into_iter().map(|(t, e)| (t, freq, e)).collect())
    }

    /// Lines of pictures completed since the last call.
    pub fn take_image(&mut self) -> Vec<MsuMrOutput> {
        self.stream_decoders()
            .flat_map(|d| d.take_image())
            .collect()
    }

    /// Exchanges the unfinished picture, which can go on in the session that follows this one.
    pub fn swap_imager(&mut self, imager: &mut MsuMrImager) {
        if let Some(decoder) = self.stream_decoders().next() {
            decoder.swap_imager(imager);
        }
    }

    fn stream_decoders(&mut self) -> impl Iterator<Item = &mut Box<dyn StreamingDecoder>> {
        self.pipelines
            .iter_mut()
            .filter_map(|p| match &mut p.sink {
                Sink::Stream(s) => Some(s.lanes.iter_mut().map(|lane| &mut lane.decoder)),
                Sink::Window(_) => None,
            })
            .flatten()
    }

    /// Ends the stream and returns whatever the decoders still held.
    pub fn finish(&mut self) -> Vec<DecodedEvent> {
        let mut events = Vec::new();
        for p in &mut self.pipelines {
            let mut found = Vec::new();
            // Push the last samples out of the channel filters.
            if let Some(c) = p.channelizer.as_mut() {
                p.baseband.clear();
                c.process(&c.tail(), &mut p.baseband);
                p.push_baseband(self.time, &mut found);
            }
            match &mut p.sink {
                Sink::Stream(s) => s.finish(&mut found),
                Sink::Window(w) => w.finish(self.time, &mut found),
            }
            events.extend(found.into_iter().map(|(t, e)| (t, p.freq_hz, e)));
        }
        self.finalize(events)
    }

    /// Replaces decoder-local times and nominal frequencies with real ones.
    fn finalize(&self, mut events: Vec<(f64, u64, DecodedEvent)>) -> Vec<DecodedEvent> {
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        events
            .into_iter()
            .map(|(t, freq_hz, mut event)| {
                event.timestamp_utc = self.time.stamp(t);
                event.freq_hz = freq_hz;
                // CW is reported at its carrier; FT8/FT4 keep the dial frequency by convention.
                if let (Some(offset), Some(audio)) = (
                    self.usb_dial_offset_hz.filter(|o| *o != 0.0),
                    event.payload["audio_hz"].as_f64(),
                ) {
                    event.freq_hz = (freq_hz as f64 + offset + audio).round().max(0.0) as u64;
                }
                event
            })
            .collect()
    }
}

/// Listening modes supported by [`AudioReceiver`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiveMode {
    WfmEu,
    WfmUs,
    Nfm,
    Am,
    Sam,
    Usb,
    Lsb,
    Cw,
}

impl ReceiveMode {
    pub fn parse(mode: &str) -> Option<Self> {
        Some(match mode.to_ascii_lowercase().as_str() {
            "wfm" | "wfm_eu" => Self::WfmEu,
            "wfm_us" => Self::WfmUs,
            "nfm" | "fm" => Self::Nfm,
            "am" => Self::Am,
            "sam" => Self::Sam,
            "usb" => Self::Usb,
            "lsb" => Self::Lsb,
            "cw" => Self::Cw,
            _ => return None,
        })
    }

    /// RF channel bandwidth.
    pub const fn bandwidth_hz(self) -> u32 {
        match self {
            Self::WfmEu | Self::WfmUs => 200_000,
            Self::Nfm => 16_000,
            Self::Am | Self::Sam => 10_000,
            Self::Usb | Self::Lsb => 2_700,
            Self::Cw => 500,
        }
    }

    /// Channel centre relative to the dial frequency.
    fn center_offset_hz(self) -> f64 {
        match self {
            Self::Usb => 1_650.0,
            Self::Lsb => -1_650.0,
            _ => 0.0,
        }
    }
}

/// Pitch of a CW carrier exactly on the dial frequency.
const CW_PITCH_HZ: f64 = 700.0;

enum AudioDemod {
    Wfm(Box<WfmDemod>, Resampler),
    Nfm(Box<NfmDemod>),
    Am(Box<AmDemod>),
    /// SSB and CW: shift the filtered sideband back to audio frequencies.
    Product(Rotator),
}

/// Fast-attack, slow-decay level control for modes whose audio follows signal strength.
struct AudioAgc {
    peak: f32,
    attack: f32,
    decay: f32,
}

impl AudioAgc {
    fn new() -> Self {
        Self {
            peak: 0.0,
            attack: 1.0 - (-1.0 / (0.002 * AUDIO_RATE_HZ as f32)).exp(),
            decay: (-1.0 / (0.5 * AUDIO_RATE_HZ as f32)).exp(),
        }
    }

    fn step(&mut self, x: f32) -> f32 {
        let level = x.abs();
        if level > self.peak {
            self.peak += self.attack * (level - self.peak);
        } else {
            self.peak *= self.decay;
        }
        (x * 0.5 / self.peak.max(1.0e-6)).clamp(-1.0, 1.0)
    }
}

/// Demodulates one channel of a wideband IQ stream to 48 kHz audio.
pub struct AudioReceiver {
    channelizer: Channelizer,
    demod: AudioDemod,
    agc: Option<AudioAgc>,
    ctcss_hz: Option<f32>,
    power_sum: f64,
    power_count: u64,
    baseband: Vec<Complex32>,
    scratch: Vec<f32>,
}

impl AudioReceiver {
    pub fn new(
        mode: ReceiveMode,
        sample_rate_hz: u32,
        center_freq_hz: u64,
        target_freq_hz: u64,
    ) -> Result<Self, FrontEndError> {
        let bandwidth = f64::from(mode.bandwidth_hz());
        let offset = channel_offset_hz(
            target_freq_hz as f64 + mode.center_offset_hz(),
            bandwidth,
            center_freq_hz,
            sample_rate_hz,
        )?;
        let if_rate = match mode {
            ReceiveMode::WfmEu | ReceiveMode::WfmUs => 240_000,
            _ => AUDIO_RATE_HZ,
        };
        let rate = if_rate as f32;
        let wfm = |demod| {
            // Keeps 15 kHz of programme audio and removes the 19 kHz stereo pilot.
            let to_audio = Resampler::new(
                f64::from(if_rate),
                f64::from(AUDIO_RATE_HZ),
                15_000.0,
                18_500.0,
            );
            AudioDemod::Wfm(Box::new(demod), to_audio)
        };
        let am = |kind| AudioDemod::Am(Box::new(AmDemod::new(rate, 5_000.0, kind)));
        let demod = match mode {
            ReceiveMode::WfmEu => wfm(WfmDemod::broadcast_eu(rate)),
            ReceiveMode::WfmUs => wfm(WfmDemod::broadcast_us(rate)),
            ReceiveMode::Nfm => AudioDemod::Nfm(Box::new(NfmDemod::new(NfmConfig {
                // Squelch belongs to the caller; never mute weak signals here.
                squelch_threshold_dbfs: -115.0,
                ..NfmConfig::standard(rate)
            }))),
            ReceiveMode::Am => am(AmMode::Envelope),
            ReceiveMode::Sam => am(AmMode::Synchronous),
            ReceiveMode::Usb | ReceiveMode::Lsb => {
                AudioDemod::Product(Rotator::new(mode.center_offset_hz(), f64::from(rate)))
            }
            ReceiveMode::Cw => AudioDemod::Product(Rotator::new(CW_PITCH_HZ, f64::from(rate))),
        };
        let needs_agc = matches!(demod, AudioDemod::Am(_) | AudioDemod::Product(_));
        Ok(Self {
            channelizer: Channelizer::new(sample_rate_hz, offset, bandwidth, if_rate),
            demod,
            agc: needs_agc.then(AudioAgc::new),
            ctcss_hz: None,
            power_sum: 0.0,
            power_count: 0,
            baseband: Vec::new(),
            scratch: Vec::new(),
        })
    }

    /// Demodulates an IQ block, appending 48 kHz mono samples to `audio`.
    pub fn process(&mut self, iq: &[Complex32], audio: &mut Vec<f32>) {
        self.baseband.clear();
        self.channelizer.process(iq, &mut self.baseband);
        let n = self.baseband.len();
        self.power_sum += self
            .baseband
            .iter()
            .map(|s| f64::from(s.norm_sqr()))
            .sum::<f64>();
        self.power_count += n as u64;
        self.scratch.clear();
        self.scratch.resize(n, 0.0);
        let first = audio.len();
        match &mut self.demod {
            AudioDemod::Wfm(demod, to_audio) => {
                demod.process(&self.baseband, &mut self.scratch);
                let real: Vec<Complex32> = self
                    .scratch
                    .iter()
                    .map(|&x| Complex32::new(x, 0.0))
                    .collect();
                self.baseband.clear();
                to_audio.process(&real, &mut self.baseband);
                audio.extend(self.baseband.iter().map(|s| s.re));
            }
            AudioDemod::Nfm(demod) => {
                let stats = demod.process(&self.baseband, &mut self.scratch);
                self.ctcss_hz = stats.ctcss_hz.or(self.ctcss_hz);
                audio.extend_from_slice(&self.scratch);
            }
            AudioDemod::Am(demod) => {
                demod.process(&self.baseband, &mut self.scratch);
                audio.extend_from_slice(&self.scratch);
            }
            AudioDemod::Product(osc) => {
                audio.extend(self.baseband.iter().map(|&s| (s * osc.next()).re));
                osc.renormalize();
            }
        }
        if let Some(agc) = self.agc.as_mut() {
            for x in &mut audio[first..] {
                *x = agc.step(*x);
            }
        }
    }

    /// Last CTCSS tone detected (NFM only).
    pub fn ctcss_hz(&self) -> Option<f32> {
        self.ctcss_hz
    }

    /// Mean in-channel power since the receiver started.
    pub fn mean_power_dbfs(&self) -> f32 {
        if self.power_count == 0 || self.power_sum <= 0.0 {
            return cq_dsp::DBFS_FLOOR;
        }
        (10.0 * (self.power_sum / self.power_count as f64).log10()) as f32
    }
}

/// Picks a hardware centre frequency for receiving one channel.
///
/// Zero-IF tuners put a DC spike and most of their 1/f noise at the centre, so narrow channels
/// are received a quarter of the sample rate away from it.
pub fn plan_lo_hz(target_freq_hz: u64, sample_rate_hz: u32, bandwidth_hz: f64) -> u64 {
    let shift = f64::from(sample_rate_hz) / 4.0;
    if shift + bandwidth_hz / 2.0 < 0.42 * f64::from(sample_rate_hz) && bandwidth_hz / 2.0 < shift {
        target_freq_hz.saturating_add(shift.round() as u64)
    } else {
        target_freq_hz
    }
}

/// Formats Unix time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_utc(unix_s: f64) -> String {
    let millis = (unix_s * 1_000.0).round() as i64;
    let (days, ms) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    // Civil-from-days (proleptic Gregorian, eras of 400 years starting on 1 March).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff]Z` (the `core:datetime` form used by `SigMF`) to Unix time.
pub fn parse_utc(text: &str) -> Option<f64> {
    let (date, time) = text
        .trim()
        .strip_suffix(['Z', 'z'])?
        .split_once(['T', 't', ' '])?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.splitn(3, ':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: f64 = t.next()?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=9_999).contains(&year)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0.0..61.0).contains(&second)
    {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((days * 86_400 + hour * 3_600 + minute * 60) as f64 + second)
}

#[cfg(test)]
mod tests;
