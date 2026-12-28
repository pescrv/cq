//! The MCP tools that drive what an open CQ Studio shows: radio settings, the activity the
//! receiver is on, and recordings. All of it goes through `serve`, so Studio sees each change.

use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::daemon::{decoder, selected_vfo, tuning, unix_now, Client};
use crate::frontend::{format_utc, plan_lo_hz};

/// Studio's order when another client runs several decoders: the first one is on screen.
const ACTIVITIES: [&str; 12] = [
    "adsb",
    "ais",
    "aprs",
    "meteor-lrpt",
    "acars",
    "pocsag",
    "vor",
    "lora",
    "dmr",
    "ft8",
    "ft4",
    "cw",
];

/// Lowest rate that holds the whole Mode S signal, and the one used instead.
const ADSB_MIN_RATE_HZ: u64 = 2_000_000;
const ADSB_RATE_HZ: u64 = 2_048_000;

fn enabled(state: &Value) -> Vec<&Value> {
    state["decoders"]
        .as_array()
        .map(|all| all.iter().filter(|d| d["enabled"] == true).collect())
        .unwrap_or_default()
}

/// What the receiver is doing, as Studio derives it: one decoder's activity, or "radio".
pub(crate) fn activity_of(state: &Value) -> String {
    let on: Vec<&str> = enabled(state)
        .iter()
        .filter_map(|d| d["instance"].as_str())
        .collect();
    ACTIVITIES
        .iter()
        .find(|a| on.contains(a))
        .copied()
        .or_else(|| on.first().copied())
        .unwrap_or("radio")
        .to_string()
}

/// A change of tuning can make `serve` stop a decoder: say which.
pub(crate) fn report_stopped_decoders(before: &Value, after: &Value, out: &mut Map<String, Value>) {
    let stopped: Vec<Value> = enabled(before)
        .iter()
        .filter_map(|d| d["instance"].as_str())
        .filter_map(|id| decoder(after, id).filter(|d| d["enabled"] != true))
        .map(|d| json!({ "id": d["instance"], "reason": d["lastError"] }))
        .collect();
    if !stopped.is_empty() {
        out.insert("decodersStopped".to_string(), json!(stopped));
    }
    out.insert("activity".to_string(), json!(activity_of(after)));
}

fn control(state: &Value, matches: impl Fn(&str) -> bool) -> Option<&Value> {
    state["hardwareSchema"]["controls"]
        .as_array()?
        .iter()
        .find(|c| c["key"].as_str().is_some_and(&matches))
}

/// Squelch and gain, as `rf_tune` takes them.
pub(crate) struct Settings {
    squelch: Option<bool>,
    squelch_db: Option<f64>,
    gain_db: Option<f64>,
    agc: Option<bool>,
}

impl Settings {
    pub fn parse(args: &Value) -> Result<Self, String> {
        let flag = |name: &str| match args.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_bool()
                .map(Some)
                .ok_or_else(|| format!("invalid {name}: expected true or false")),
        };
        let level = |name: &str, min: f64, max: f64| match args.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_f64()
                .filter(|x| (min..=max).contains(x))
                .map(Some)
                .ok_or_else(|| format!("invalid {name}: expected {min}..={max}")),
        };
        let out = Self {
            squelch: flag("squelch")?,
            squelch_db: level("squelchDb", -160.0, 0.0)?,
            gain_db: level("gainDb", 0.0, 60.0)?,
            agc: flag("agc")?,
        };
        if out.agc == Some(true) && out.gain_db.is_some() {
            return Err("pass gainDb or agc=true, not both".to_string());
        }
        Ok(out)
    }

    pub fn is_empty(&self) -> bool {
        self.squelch.is_none()
            && self.squelch_db.is_none()
            && self.gain_db.is_none()
            && self.agc.is_none()
    }

    pub fn apply(&self, client: &mut Client, tuned: bool) -> Result<(), String> {
        let partly = |e: String| {
            if tuned {
                format!("tuning applied, settings not (all) applied: {e}")
            } else {
                e
            }
        };
        if self.squelch.is_some() || self.squelch_db.is_some() {
            let mut params = json!({});
            if let Some(on) = self.squelch {
                params["enabled"] = json!(on);
            }
            if let Some(level) = self.squelch_db {
                params["level"] = json!(level);
            }
            client.call("radio.setSquelch", &params).map_err(partly)?;
        }
        // A manual gain has no effect while AGC is on.
        let agc = self.agc.or(self.gain_db.map(|_| false));
        for (key, value) in [
            ("agc", agc.map(Value::from)),
            ("gain", self.gain_db.map(Value::from)),
        ] {
            if let Some(value) = value {
                client
                    .call("source.setParams", &json!({ "key": key, "value": value }))
                    .map_err(partly)?;
            }
        }
        Ok(())
    }

    /// The settings as the daemon now has them.
    pub fn report(&self, state: &Value, out: &mut Map<String, Value>) {
        if self.squelch.is_some() || self.squelch_db.is_some() {
            out.insert(
                "squelch".to_string(),
                state["radio"]["squelchEnabled"].clone(),
            );
            out.insert(
                "squelchDb".to_string(),
                state["radio"]["squelchLevel"].clone(),
            );
        }
        if self.gain_db.is_some() || self.agc.is_some() {
            for (key, name) in [("gain", "gainDb"), ("agc", "agc")] {
                if let Some(c) = control(state, |k| k == key) {
                    out.insert(name.to_string(), c["value"].clone());
                }
            }
        }
    }
}

/// The receiver as it was in Radio, to return to.
#[derive(Debug, Clone)]
pub struct RadioMemory {
    center_hz: u64,
    offset_hz: f64,
    sample_rate_hz: u64,
    mode: Value,
    gain: Option<(String, Value)>,
}

fn current_gain(state: &Value) -> Option<(String, Value)> {
    if control(state, |k| k == "agc").is_some_and(|c| c["value"] == true) {
        return Some(("agc".to_string(), json!(true)));
    }
    let manual = control(state, |k| k.contains("gain"))?;
    Some((manual["key"].as_str()?.to_string(), manual["value"].clone()))
}

fn offset_of(state: &Value) -> f64 {
    selected_vfo(state)
        .and_then(|v| v["offset"].as_f64())
        .unwrap_or(0.0)
}

fn radio_memory(state: &Value) -> RadioMemory {
    RadioMemory {
        center_hz: state["centerFreq"].as_f64().unwrap_or(0.0).round() as u64,
        offset_hz: offset_of(state),
        sample_rate_hz: state["sampleRate"].as_f64().unwrap_or(0.0).round() as u64,
        mode: state["radio"]["mode"].clone(),
        gain: current_gain(state),
    }
}

fn set_param(client: &mut Client, key: &str, value: &Value) -> Result<(), String> {
    client
        .call("source.setParams", &json!({ "key": key, "value": value }))
        .map(drop)
}

fn set_offset(client: &mut Client, offset_hz: f64) -> Result<(), String> {
    let state = client.state()?;
    if (offset_of(&state) - offset_hz).abs() > 0.5 {
        client.call("vfo.setOffset", &json!({ "offset": offset_hz }))?;
    }
    Ok(())
}

fn restore(client: &mut Client, saved: &RadioMemory) -> Result<(), String> {
    let now = client.state()?;
    if saved.sample_rate_hz > 0 && now["sampleRate"].as_f64() != Some(saved.sample_rate_hz as f64) {
        set_param(client, "sampleRate", &json!(saved.sample_rate_hz))?;
    }
    if client.state()?["centerFreq"].as_f64() != Some(saved.center_hz as f64) {
        client.call("tuner.setFrequency", &json!({ "freq": saved.center_hz }))?;
    }
    set_offset(client, saved.offset_hz)?;
    if saved.mode.is_string() && client.state()?["radio"]["mode"] != saved.mode {
        client.call("radio.setMode", &json!({ "mode": saved.mode }))?;
    }
    if let Some((key, value)) = &saved.gain {
        if current_gain(&client.state()?).as_ref() != saved.gain.as_ref() {
            set_param(client, key, value)?;
        }
    }
    Ok(())
}

/// Stop every other decoder and put the receiver on `id`'s channel, as Studio does.
fn start_activity(client: &mut Client, id: &str, freq_hz: Option<u64>) -> Result<(), String> {
    let state = client.state()?;
    for other in enabled(&state) {
        if other["instance"] != id {
            client.call(
                "decoders.setEnabled",
                &json!({ "instance": other["instance"], "enabled": false }),
            )?;
        }
    }
    let target = decoder(&state, id).ok_or_else(|| format!("serve has no decoder {id}"))?;
    let mut enable = json!({ "instance": id, "enabled": true });
    let channel = freq_hz.or_else(|| target["defaultFrequency"].as_u64());
    // A recording has its own frequency, rate and gain: only the decoder can be started.
    let replay = state["selectedSource"]
        .as_str()
        .is_some_and(|s| s.starts_with("sigmf"));
    if let Some(channel) = channel.filter(|_| !replay) {
        let mut rate = state["sampleRate"].as_f64().unwrap_or(0.0).round() as u64;
        if id == "adsb" && rate < ADSB_MIN_RATE_HZ {
            rate = ADSB_RATE_HZ;
            set_param(client, "sampleRate", &json!(rate))?;
        }
        // AIS has two channels, either side of the default frequency.
        let centre = if id == "ais" {
            channel
        } else {
            let width = match id {
                "adsb" => 2_000_000.0,
                "lora" => target["bandwidthHz"].as_f64().unwrap_or(125_000.0),
                "meteor-lrpt" => 150_000.0,
                "noaa-apt" => 40_000.0,
                _ => 12_500.0,
            };
            plan_lo_hz(channel, u32::try_from(rate).unwrap_or(u32::MAX), width)
        };
        if state["centerFreq"].as_f64() != Some(centre as f64) {
            client.call("tuner.setFrequency", &json!({ "freq": centre }))?;
        }
        // Only what is heard depends on the offset: a refusal must not stop the decoder.
        let _ = set_offset(client, channel as f64 - centre as f64);
        if id != "ais" {
            enable["freqHz"] = json!(channel);
        }
        // Aircraft pulses are weak: a gain chosen for broadcast FM misses them.
        if id == "adsb" && control(&state, |k| k == "agc").is_some() {
            set_param(client, "agc", &json!(true))?;
        }
    }
    client.call("decoders.setEnabled", &enable).map(drop)
}

/// Messages of one activity shown by `rf_activity`.
const ACTIVITY_MESSAGES: usize = 8;

/// What the receiver is on now and what that activity heard.
fn read_activity(client: &mut Client, minutes: f64) -> Result<Map<String, Value>, String> {
    let state = client.state()?;
    let activity = activity_of(&state);
    let mut out = tuning(&state);
    out.insert("activity".to_string(), json!(activity));
    out.insert(
        "enabledDecoders".to_string(),
        json!(enabled(&state)
            .iter()
            .map(|d| json!({
                "id": d["instance"],
                "frequenciesHz": d["frequencies"],
                "messageCount": d["messageCount"],
            }))
            .collect::<Vec<_>>()),
    );
    if activity != "radio" {
        let since = ((unix_now() - minutes * 60.0).max(0.0) * 1_000.0) as u64;
        let history = client.call(
            "history.query",
            &json!({ "sinceMs": since, "kind": "messages", "limit": 500 }),
        )?;
        let messages: Vec<Value> = history["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["decoder"] == activity.as_str())
            .take(ACTIVITY_MESSAGES)
            .map(|m| {
                let text = m["message"].as_str().unwrap_or_default();
                json!({
                    "utc": m["timestampMs"].as_u64().map(|ms| format_utc(ms as f64 / 1_000.0)),
                    "freqHz": m["freqHz"],
                    "message": text.chars().take(160).collect::<String>(),
                })
            })
            .collect();
        out.insert("sinceMinutes".to_string(), json!(minutes));
        out.insert("messages".to_string(), json!(messages));
    }
    Ok(out)
}

/// `rf_activity`.
pub fn activity(
    client: &mut Client,
    args: &Value,
    memory: &mut Option<RadioMemory>,
) -> Result<Map<String, Value>, String> {
    let minutes = match args.get("sinceMinutes") {
        None | Some(Value::Null) => 10.0,
        Some(v) => v
            .as_f64()
            .filter(|m| *m > 0.0 && *m <= 1_440.0)
            .ok_or("invalid sinceMinutes: expected 0-1440")?,
    };
    match args.get("action").and_then(Value::as_str) {
        None | Some("get") => return read_activity(client, minutes),
        Some("set") => {}
        Some(other) => return Err(format!("unknown action '{other}': get or set")),
    }
    let target = args
        .get("activity")
        .and_then(Value::as_str)
        .ok_or("action 'set' needs activity: \"radio\" or a decoder id")?;
    let freq = match args.get("freqHz") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|f| (0.0..=100e9).contains(f))
                .ok_or("invalid freqHz: expected a frequency in Hz")?
                .round() as u64,
        ),
    };
    let mut before = client.state()?;
    if target != "radio" && decoder(&before, target).is_none() {
        return Err(format!(
            "serve has no decoder '{target}'; nothing was changed"
        ));
    }
    let sweep_stopped = before["live"]["sweep"]["active"] == true;
    if sweep_stopped {
        // Switching activity takes the receiver over, from where it was before the sweep.
        client.call("sweep.stop", &Value::Null)?;
        before = client.state()?;
    }
    if before["sigmf"]["active"] == true || before["recorder"]["active"] == true {
        return Err(
            "a recording is in progress and switching would change it; stop it first \
             (rf_record_replay). Nothing was changed"
                .to_string(),
        );
    }
    let was = activity_of(&before);
    let mut restored = None;
    if target == "radio" {
        for on in enabled(&before) {
            client.call(
                "decoders.setEnabled",
                &json!({ "instance": on["instance"], "enabled": false }),
            )?;
        }
        if was != "radio" {
            if let Some(saved) = memory.as_ref() {
                restore(client, saved).map_err(|e| {
                    format!("decoders stopped, but the previous tuning was not restored: {e}")
                })?;
                restored = Some(true);
            } else {
                // Somebody else switched: what Radio was doing is not known here.
                restored = Some(false);
            }
        }
    } else {
        if was == "radio" {
            *memory = Some(radio_memory(&before));
        }
        if let Err(err) = start_activity(client, target, freq) {
            let undone = if was == "radio" {
                memory
                    .as_ref()
                    .map_or(Ok(()), |saved| restore(client, saved))
            } else {
                Ok(())
            };
            return Err(match undone {
                Ok(()) if was != "radio" => format!(
                    "could not switch to {target}: {err}; {was} may have been stopped (see \
                     rf_activity)"
                ),
                Ok(()) => format!("could not switch to {target}: {err}"),
                Err(e) => format!("could not switch to {target}: {err}; not restored: {e}"),
            });
        }
    }
    // Give the daemon a moment to refuse a source that cannot do it.
    std::thread::sleep(Duration::from_millis(200));
    let mut out = read_activity(client, minutes)?;
    out.insert("previousActivity".to_string(), json!(was));
    if sweep_stopped {
        out.insert("sweepStopped".to_string(), json!(true));
    }
    if let Some(restored) = restored {
        out.insert("previousTuningRestored".to_string(), json!(restored));
    }
    Ok(out)
}

fn recording_seconds(args: &Value) -> Result<Option<u64>, String> {
    match args.get("seconds") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|s| (1..=60).contains(s))
            .map(Some)
            .ok_or_else(|| "invalid seconds: expected 1..=60".to_string()),
    }
}

/// `rf_record_replay`: the daemon's own recorders. Files stay in its data directory.
pub fn record(client: &mut Client, args: &Value) -> Result<Map<String, Value>, String> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("status");
    let seconds = recording_seconds(args)?;
    let result = match action {
        "status" => Value::Null,
        "audio_start" => client.call("recorder.start", &json!({}))?,
        "audio_stop" => client.call("recorder.stop", &json!({}))?,
        "sigmf_start" => client.call("sigmf.start", &Value::Null)?,
        "sigmf_stop" => client.call("sigmf.stop", &Value::Null)?,
        "replay_start" => {
            let mut params = json!({ "enabled": true });
            if let Some(s) = seconds {
                params["seconds"] = json!(s);
            }
            client.call("replay.configure", &params)?
        }
        "replay_stop" => client.call("replay.configure", &json!({ "enabled": false }))?,
        "replay_dump" => {
            let params = seconds.map_or_else(|| json!({}), |s| json!({ "seconds": s }));
            client.call("replay.dumpLast", &params)?
        }
        "list" => client.call("recordings.list", &Value::Null)?,
        other => {
            return Err(format!(
                "unknown action '{other}': status, list, audio_start, audio_stop, sigmf_start, \
                 sigmf_stop, replay_start, replay_stop or replay_dump"
            ))
        }
    };
    let state = client.state()?;
    let mut out = tuning(&state);
    out.insert("action".to_string(), json!(action));
    if action == "list" {
        let files: Vec<Value> = result["files"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                json!({
                    "name": f["name"],
                    "bytes": f["bytes"],
                    "utc": f["modifiedMs"].as_u64().map(|ms| format_utc(ms as f64 / 1_000.0)),
                })
            })
            .collect();
        out.insert("directory".to_string(), result["directory"].clone());
        out.insert("total".to_string(), result["total"].clone());
        out.insert("files".to_string(), json!(files));
    } else if !result.is_null() {
        out.insert("result".to_string(), result);
    }
    out.insert(
        "recording".to_string(),
        json!({
            "audio": state["recorder"]["active"] == true,
            "iq": state["sigmf"]["active"] == true,
            "replayBuffer": state["replay"]["enabled"] == true,
        }),
    );
    Ok(out)
}
