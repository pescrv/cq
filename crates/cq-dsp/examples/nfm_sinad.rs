//! SINAD of the NFM receive path against CNR, with and without the impulse blanker.
//!
//! `cargo run --release -p cq-dsp --example nfm_sinad`
//!
//! A 1 kHz tone at 3 kHz deviation is sent at 240 kS/s in white noise, filtered to a 12.5 kHz
//! channel as the receiver does, demodulated and low-passed. CNR is carrier power over the noise
//! power in 12.5 kHz. Impulses are wideband 21 µs pulses of random phase, added before the
//! channel filter, their amplitude given relative to the carrier.

use std::f64::consts::TAU;

use cq_dsp::{AudioDecimator, Channelizer, ImpulseBlanker, NfmConfig, NfmDemod};
use num_complex::Complex32;

const RF_RATE: u32 = 240_000;
const AUDIO_RATE: u32 = 48_000;
const TONE_HZ: f64 = 1_000.0;
const SECONDS: usize = 10;
const PULSE_SAMPLES: usize = 5;

struct Random(u64);

impl Random {
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 1.0) / (1_u64 << 53) as f64
    }
}

#[derive(Clone, Copy)]
struct Impulses {
    per_second: usize,
    amplitude: f64,
}

fn signal(cnr_db: Option<f64>, carrier: bool, impulses: Option<Impulses>) -> Vec<Complex32> {
    let n = RF_RATE as usize * SECONDS;
    // Noise power per real component at the RF rate.
    let sigma = cnr_db.map_or(0.0, |cnr| {
        (10_f64.powf(-cnr / 10.0) * f64::from(RF_RATE) / 12_500.0 / 2.0).sqrt()
    });
    let mut noise = Random(0x2545_F491_4F6C_DD1D);
    let mut pulses = Random(0x9E37_79B9_7F4A_7C15);
    let mut iq: Vec<Complex32> = (0..n)
        .map(|i| {
            let phase = 3_000.0 / TONE_HZ * (TAU * TONE_HZ * i as f64 / f64::from(RF_RATE)).sin();
            let level = if carrier { 1.0 } else { 0.0 };
            let r = sigma * (-2.0 * noise.uniform().ln()).sqrt();
            let a = TAU * noise.uniform();
            Complex32::new(
                (level * phase.cos() + r * a.cos()) as f32,
                (level * phase.sin() + r * a.sin()) as f32,
            )
        })
        .collect();
    if let Some(imp) = impulses {
        let period = RF_RATE as usize / imp.per_second;
        for slot in iq.chunks_exact_mut(period) {
            let at = (pulses.uniform() * (period - PULSE_SAMPLES) as f64) as usize;
            let a = TAU * pulses.uniform();
            let pulse = Complex32::new(
                (imp.amplitude * a.cos()) as f32,
                (imp.amplitude * a.sin()) as f32,
            );
            for s in &mut slot[at..at + PULSE_SAMPLES] {
                *s += pulse;
            }
        }
    }
    iq
}

fn receive(iq: &[Complex32], blanker: bool) -> (Vec<f32>, usize) {
    let mut channel =
        Channelizer::with_transition(RF_RATE, 0.0, 10_000.0, AUDIO_RATE, Some(2_500.0));
    let mut config = NfmConfig::standard(AUDIO_RATE as f32);
    config.squelch_threshold_dbfs = f32::MIN;
    let mut demod = NfmDemod::new(config);
    let mut low_pass = AudioDecimator::new(4_000.0, 2_500.0, f64::from(AUDIO_RATE), 1);
    let (mut audio, mut muted) = (Vec::new(), 0);
    let (mut baseband, mut input) = (Vec::new(), Vec::new());
    let mut noise_blanker = ImpulseBlanker::new(RF_RATE);
    for block in iq.chunks(4_800) {
        baseband.clear();
        input.clear();
        if blanker {
            muted += noise_blanker.process(block, &mut input);
        } else {
            input.extend_from_slice(block);
        }
        channel.process(&input, &mut baseband);
        let mut demodulated = vec![0.0; baseband.len()];
        demod.process(&baseband, &mut demodulated);
        let mut out = vec![0.0; demodulated.len() + 1];
        let produced = low_pass.process(&demodulated, &mut out);
        audio.extend_from_slice(&out[..produced]);
    }
    (audio, muted)
}

/// Signal, noise and distortion over noise and distortion, after the first second.
#[allow(clippy::many_single_char_names)] // Signal processing notation.
fn sinad_db(audio: &[f32]) -> f64 {
    let whole = &audio[AUDIO_RATE as usize..];
    // Whole tone periods, so the mean and the tone are orthogonal.
    let x = &whole[..whole.len() / 48 * 48];
    let n = x.len() as f64;
    let mean = x.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let (mut re, mut im, mut total) = (0.0, 0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let v = f64::from(v) - mean;
        let (s, c) = (TAU * TONE_HZ * i as f64 / f64::from(AUDIO_RATE)).sin_cos();
        re += v * c;
        im += v * s;
        total += v * v;
    }
    let tone = 2.0 * (re * re + im * im) / (n * n);
    10.0 * (total / n / (total / n - tone)).log10()
}

fn main() {
    let cases = [
        ("no impulses", None),
        ("20/s x10", Some((20, 10.0))),
        ("20/s x30", Some((20, 30.0))),
        ("100/s x30", Some((100, 30.0))),
        ("20/s x100", Some((20, 100.0))),
    ];
    println!("SINAD in dB, blanker off / on (share of samples blanked)");
    print!("CNR dB ");
    for (name, _) in cases {
        print!("| {name:<22}");
    }
    println!();
    let cnrs = (-3..=15)
        .map(f64::from)
        .chain([20.0, 30.0, 40.0])
        .map(Some)
        .chain([None]);
    for cnr in cnrs {
        print!("{:>6} ", cnr.map_or("clean".into(), |c| format!("{c}")));
        for (_, impulses) in cases {
            let impulses = impulses.map(|(per_second, amplitude)| Impulses {
                per_second,
                amplitude,
            });
            let iq = signal(cnr, true, impulses);
            let off = receive(&iq, false).0;
            let (on, muted) = receive(&iq, true);
            print!(
                "| {:>5.1} / {:>5.1} ({:>4.1}%) ",
                sinad_db(&off),
                sinad_db(&on),
                100.0 * muted as f64 / iq.len() as f64
            );
        }
        println!();
    }
    // An empty channel with the squelch off must stay hiss.
    let iq = signal(Some(0.0), false, None);
    let (_, muted) = receive(&iq, true);
    println!(
        "noise only: {:.1}% blanked",
        100.0 * muted as f64 / iq.len() as f64
    );
}
