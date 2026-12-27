//! MCP tools that need the signal itself from the daemon: the last picture, and survey,
//! identify and listen, which use `serve`'s own recorders and then look at the file.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use cq_engine::LiveMode;
use cq_protocol::SimgFrame;
use serde_json::{json, Map, Value};

use crate::daemon::{selected_vfo, tuning, unix_now, Client, Endpoint};
use crate::frontend::{format_utc, plan_lo_hz};
use crate::pictures::encode_png;
use crate::ws::base64_encode;

/// Uncompressed pixels of the picture sent to the assistant (the PNG is not compressed).
const MAX_PICTURE_PIXEL_BYTES: usize = 1_200_000;
/// Longest side worth sending.
const MAX_PICTURE_SIDE: usize = 1568;

/// Share of the sample rate, either side of the centre, that is received without roll-off.
const USABLE_HALF: f64 = 0.4;

/// `rf_picture`: the last picture the daemon received, as a PNG.
pub fn picture(client: &mut Client) -> Result<(Map<String, Value>, String), String> {
    let summary = client.call("history.picture", &Value::Null)?;
    let frames = summary["frames"].as_u64().unwrap_or(0) as usize;
    let info = &summary["picture"];
    if frames == 0 || !info.is_object() {
        return Err(
            "serve has no picture: none was received (a picture needs an enabled satellite \
             decoder during a pass)"
                .to_string(),
        );
    }
    let strips: Vec<SimgFrame> = client
        .picture_strips(frames, Duration::from_secs(20))?
        .iter()
        .map(|bytes| SimgFrame::decode(bytes).map_err(|e| format!("serve sent a bad strip: {e}")))
        .collect::<Result<_, _>>()?;
    if strips.len() < frames {
        return Err(format!(
            "serve sent only {} of the picture's {frames} strips",
            strips.len()
        ));
    }
    let (width, channels, png, scale, height) = compose(&strips)?;

    let utc = |v: &Value| v.as_u64().map(|ms| format_utc(ms as f64 / 1_000.0));
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| out.insert(key.to_string(), value);
    put("backend", json!("serve"));
    put("decoder", info["decoder"].clone());
    put("startUtc", json!(utc(&info["startMs"])));
    put("endUtc", json!(utc(&info["endMs"])));
    put("width", json!(width / scale));
    put("height", json!(height / scale));
    put("fullWidth", json!(width));
    put("fullHeight", json!(height));
    put("channels", json!(channels));
    put("complete", info["complete"].clone());
    let simulated = info["simulated"] == true;
    put("simulated", json!(simulated));
    if simulated {
        put("warning", json!(crate::mcp::SIMULATED_WARNING));
    }
    Ok((out, base64_encode(&png)))
}

/// Put the strips in their rows and shrink the result by a whole factor.
/// Returns width, channels, PNG, factor and height, the sizes before shrinking.
fn compose(strips: &[SimgFrame]) -> Result<(usize, usize, Vec<u8>, usize, usize), String> {
    let first = strips.first().ok_or("the picture has no strips")?;
    let (width, channels) = (first.width as usize, usize::from(first.channels));
    if width == 0 || !matches!(channels, 1 | 3) {
        return Err(format!(
            "unsupported picture: {width} wide, {channels} channels"
        ));
    }
    let same = |s: &&SimgFrame| s.width as usize == width && usize::from(s.channels) == channels;
    let height = strips
        .iter()
        .filter(same)
        .map(|s| s.row_index as usize + s.row_count as usize)
        .max()
        .unwrap_or(0);
    let mut scale = 1;
    while width.max(height) / scale > MAX_PICTURE_SIDE
        || (width / scale) * (height / scale) * channels > MAX_PICTURE_PIXEL_BYTES
    {
        scale += 1;
    }
    let (w, h) = (width / scale, height / scale);
    if w == 0 || h == 0 {
        return Err(format!(
            "the picture is too small to show: {width}x{height}"
        ));
    }
    // Sum each block, so that no full-size copy is needed.
    let mut sums = vec![0u32; w * h * channels];
    for strip in strips.iter().filter(same) {
        for (r, row) in strip.pixels.chunks_exact(width * channels).enumerate() {
            let y = (strip.row_index as usize + r) / scale;
            if y >= h {
                continue;
            }
            for (x, pixel) in row.chunks_exact(channels).take(w * scale).enumerate() {
                for (c, &value) in pixel.iter().enumerate() {
                    sums[(y * w + x / scale) * channels + c] += u32::from(value);
                }
            }
        }
    }
    let area = (scale * scale) as u32;
    let pixels: Vec<u8> = sums.iter().map(|&s| (s / area).min(255) as u8).collect();
    let png = encode_png(w as u32, h as u32, channels as u8, &pixels).map_err(|e| e.to_string())?;
    Ok((width, channels, png, scale, height))
}

/// The daemon's state, refused unless it is receiving.
fn running_state(client: &mut Client) -> Result<Value, String> {
    let state = client.state()?;
    if state["running"] == true {
        Ok(state)
    } else {
        Err("the source is stopped: nothing is being received".to_string())
    }
}

const SWEEPING: &str = "a sweep is running; stop it first (rf_sentinel stop). Nothing was changed";

/// Retuning takes the receiver away from whoever is using it.
fn free_to_retune(state: &Value) -> Result<(), String> {
    let decoding = state["decoders"]
        .as_array()
        .is_some_and(|all| all.iter().any(|d| d["enabled"] == true));
    if state["live"]["sweep"]["active"] == true {
        return Err(SWEEPING.to_string());
    }
    if decoding || state["recorder"]["active"] == true || state["sigmf"]["active"] == true {
        return Err(
            "this needs a retune, but the receiver is decoding or recording; stop that first \
             (rf_activity, rf_record_replay). Nothing was changed"
                .to_string(),
        );
    }
    Ok(())
}

struct Tuning {
    center_hz: u64,
    offset_hz: f64,
    mode: Value,
    bandwidth: Value,
}

fn saved_tuning(state: &Value) -> Tuning {
    Tuning {
        center_hz: state["centerFreq"].as_f64().unwrap_or(0.0).round() as u64,
        offset_hz: selected_vfo(state)
            .and_then(|v| v["offset"].as_f64())
            .unwrap_or(0.0),
        mode: state["radio"]["mode"].clone(),
        bandwidth: state["radio"]["bandwidth"].clone(),
    }
}

/// Put back whatever was changed to look or listen.
fn put_back(client: &mut Client, saved: &Tuning) -> Result<(), String> {
    let now = saved_tuning(&client.state()?);
    if now.center_hz != saved.center_hz {
        client.call("tuner.setFrequency", &json!({ "freq": saved.center_hz }))?;
    }
    if (saved_tuning(&client.state()?).offset_hz - saved.offset_hz).abs() > 0.5 {
        client.call("vfo.setOffset", &json!({ "offset": saved.offset_hz }))?;
    }
    if now.mode != saved.mode && saved.mode.is_string() {
        client.call("radio.setMode", &json!({ "mode": saved.mode }))?;
    }
    if saved_tuning(&client.state()?).bandwidth != saved.bandwidth {
        if let Some(bw) = saved.bandwidth.as_f64() {
            client.call("radio.setBandwidth", &json!({ "bandwidth": bw.round() }))?;
        }
    }
    Ok(())
}

/// Which IQ window a survey or an identification needs.
pub enum Window {
    /// The range must be inside the captured spectrum.
    Range(u64, u64),
    /// Analysed with `freq` at the centre, as with `--device`.
    Centred(u64),
}

/// IQ recorded by the daemon for one analysis.
pub struct Capture {
    pub meta_path: String,
    pub sample_rate_hz: u32,
    pub retuned: bool,
    /// The daemon's labels for what was received.
    pub labels: Map<String, Value>,
    files: Vec<PathBuf>,
}

impl Capture {
    /// The recording was only made to be analysed.
    pub fn delete(&self) {
        for file in &self.files {
            if let Err(err) = fs::remove_file(file) {
                eprintln!(
                    "cq-sentinel mcp: warning: '{}' not deleted: {err}",
                    file.display()
                );
            }
        }
    }
}

/// Record `dwell` of IQ on the daemon, retuning first (and back afterwards) if needed.
pub fn capture(
    client: &mut Client,
    endpoint: &Endpoint,
    window: &Window,
    dwell: Duration,
) -> Result<Capture, String> {
    if !endpoint.is_local() {
        return Err(
            "this reads the daemon's recording from disk, so mcp must run on the same machine \
             as serve; nothing was tuned"
                .to_string(),
        );
    }
    let state = running_state(client)?;
    if state["sigmf"]["active"] == true {
        return Err("an IQ recording is already in progress; nothing was changed".to_string());
    }
    let center = state["centerFreq"].as_f64().unwrap_or(0.0);
    let rate = state["sampleRate"].as_f64().unwrap_or(0.0);
    let target = match *window {
        Window::Centred(freq) => ((freq as f64 - center).abs() > 1.0).then_some(freq),
        Window::Range(lo, hi) => {
            let usable = 2.0 * USABLE_HALF * rate;
            if (hi - lo) as f64 > usable {
                return Err(format!(
                    "one call covers one window of {usable:.0} Hz; ask for a narrower range. \
                     Nothing was tuned"
                ));
            }
            let inside = lo as f64 >= center - USABLE_HALF * rate
                && hi as f64 <= center + USABLE_HALF * rate;
            (!inside).then_some(lo + (hi - lo) / 2)
        }
    };
    let saved = saved_tuning(&state);
    if let Some(freq) = target {
        free_to_retune(&state)?;
        client.call("tuner.setFrequency", &json!({ "freq": freq }))?;
    }
    let recorded = record_iq(client, dwell);
    let restored = if target.is_some() {
        put_back(client, &saved)
    } else {
        Ok(())
    };
    let (stopped, state) = recorded.map_err(|e| match &restored {
        Ok(()) => e,
        Err(why) => format!("{e}; the receiver was not put back: {why}"),
    })?;
    let path = |key: &str| stopped[key].as_str().map(str::to_string);
    let (Some(meta_path), Some(data_path)) = (path("metaPath"), path("dataPath")) else {
        return Err("serve did not say where it recorded".to_string());
    };
    let files: Vec<PathBuf> = [&meta_path, &data_path]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if !files.iter().all(|f| f.is_file()) {
        return Err(format!(
            "the daemon's recording '{meta_path}' cannot be read from here"
        ));
    }
    let mut labels = tuning(&state);
    if let Err(why) = restored {
        labels.insert("tuningNotRestored".to_string(), json!(why));
    }
    Ok(Capture {
        meta_path,
        sample_rate_hz: rate.round() as u32,
        retuned: target.is_some(),
        labels,
        files,
    })
}

/// The stop answer, and the state while recording.
fn record_iq(client: &mut Client, dwell: Duration) -> Result<(Value, Value), String> {
    client.call("sigmf.start", &Value::Null)?;
    let heard = client.listen(dwell);
    let state = client.state();
    let stopped = client.call("sigmf.stop", &Value::Null);
    heard?;
    Ok((stopped?, state?))
}

/// RMS and peak of a 16-bit mono WAV, in dBFS.
fn audio_levels(path: &str) -> Option<(f64, f64)> {
    let bytes = fs::read(path).ok()?;
    let data = bytes.get(44..)?;
    let (mut sum, mut peak, mut count) = (0.0f64, 0.0f64, 0u64);
    for sample in data.chunks_exact(2) {
        let x = f64::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0;
        sum += x * x;
        peak = peak.max(x.abs());
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let db = |x: f64| (200.0 * x.max(1e-6).log10()).round() / 10.0;
    Some((db((sum / count as f64).sqrt()), db(peak)))
}

/// `rf_listen`: the daemon's demodulated audio of one frequency, to a WAV in its data
/// directory. The receiver is put back afterwards.
pub fn listen(client: &mut Client, args: &Value) -> Result<Map<String, Value>, String> {
    let freq = args
        .get("freqHz")
        .and_then(Value::as_f64)
        .filter(|f| (0.0..=100e9).contains(f))
        .ok_or("invalid freqHz: expected a frequency in Hz")?
        .round() as u64;
    let seconds = match args.get("durationSec") {
        None | Some(Value::Null) => 5.0,
        Some(v) => v
            .as_f64()
            .filter(|s| (0.5..=60.0).contains(s))
            .ok_or("invalid durationSec: expected 0.5..=60")?,
    };
    if args.get("format").is_some_and(|f| f != "wav") {
        return Err("only format 'wav' is implemented".to_string());
    }
    let state = running_state(client)?;
    let mode = match args.get("mode").and_then(Value::as_str) {
        None => None,
        Some(name) => {
            LiveMode::parse(name).ok_or_else(|| {
                format!("unknown mode '{name}': serve has nfm, wfm, am, sam, usb, lsb and cw")
            })?;
            Some(name.trim().to_ascii_uppercase())
        }
    };
    if state["live"]["sweep"]["active"] == true {
        return Err(SWEEPING.to_string());
    }
    if state["recorder"]["active"] == true {
        return Err("an audio recording is already in progress; nothing was changed".to_string());
    }
    let wanted = mode
        .clone()
        .or_else(|| state["radio"]["mode"].as_str().map(str::to_string))
        .unwrap_or_default();
    let bandwidth = LiveMode::parse(&wanted).map_or(16_000, LiveMode::default_bandwidth_hz);
    let center = state["centerFreq"].as_f64().unwrap_or(0.0);
    let rate = state["sampleRate"].as_f64().unwrap_or(0.0);
    let inside = (freq as f64 - center).abs() + f64::from(bandwidth) / 2.0 <= USABLE_HALF * rate;
    let saved = saved_tuning(&state);
    let new_center = if inside {
        center.round() as u64
    } else {
        free_to_retune(&state)?;
        plan_lo_hz(freq, rate.round() as u32, f64::from(bandwidth))
    };

    let listened = record_audio(client, new_center, freq, mode.as_deref(), seconds);
    let restored = put_back(client, &saved);
    let (stopped, during) = listened.map_err(|e| match &restored {
        Ok(()) => e,
        Err(why) => format!("{e}; the receiver was not put back: {why}"),
    })?;

    let mut out = tuning(&during);
    let path = stopped["dataPath"].as_str().unwrap_or_default().to_string();
    let mut put = |key: &str, value: Value| out.insert(key.to_string(), value);
    put("freqHz", json!(freq));
    put("retuned", json!(!inside));
    put("listenedUntilUtc", json!(format_utc(unix_now())));
    put("audioPath", json!(path));
    put("samples", stopped["samples"].clone());
    put("durationSec", stopped["durationSec"].clone());
    put("powerDbfs", during["live"]["vfoPowerDbfs"].clone());
    put("snrDb", during["live"]["vfoSnrDb"].clone());
    put("squelchOpen", during["live"]["squelchOpen"].clone());
    if let Some((rms, peak)) = audio_levels(&path) {
        put("audioRmsDbfs", json!(rms));
        put("audioPeakDbfs", json!(peak));
    }
    if let Err(why) = restored {
        put("tuningNotRestored", json!(why));
    }
    Ok(out)
}

fn record_audio(
    client: &mut Client,
    center_hz: u64,
    freq_hz: u64,
    mode: Option<&str>,
    seconds: f64,
) -> Result<(Value, Value), String> {
    if client.state()?["centerFreq"].as_f64() != Some(center_hz as f64) {
        client.call("tuner.setFrequency", &json!({ "freq": center_hz }))?;
    }
    let offset = freq_hz as f64 - center_hz as f64;
    client.call("vfo.setOffset", &json!({ "offset": offset }))?;
    if let Some(mode) = mode {
        client.call("radio.setMode", &json!({ "mode": mode }))?;
    }
    client.call("recorder.start", &json!({}))?;
    let heard = client.listen(Duration::from_secs_f64(seconds));
    let during = client.state();
    let stopped = client.call("recorder.stop", &json!({}));
    heard?;
    Ok((stopped?, during?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_are_placed_by_row_and_shrunk_by_averaging() {
        let strip = |row_index, value| SimgFrame {
            width: 2,
            row_index,
            row_count: 1,
            channels: 1,
            flags: 0,
            seq: 0,
            timestamp_ms: 0,
            pixels: vec![value, value + 2],
        };
        // Out of order: rows are placed where they say.
        let (width, channels, png, scale, height) =
            compose(&[strip(1, 30), strip(0, 10)]).expect("picture");
        assert_eq!((width, channels, scale, height), (2, 1, 1, 2));
        assert_eq!(png, encode_png(2, 2, 1, &[10, 12, 30, 32]).expect("png"));
    }
}
